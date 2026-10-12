//! Installing, updating and uninstalling one catalogue entry. Blocking functions for the
//! worker thread; no UI, no threads of their own, no settings writes (the caller stores the
//! returned `Record`).
//!
//! The pipeline, in order (`plans/20261009.WebPluginCatalog.md` section 2.3): refuse early
//! (`plan_install_in`) -> lock -> download -> verify -> list -> `safe_members` -> extract only
//! those -> probe every plugin in a child process -> place -> clean up. Nothing reaches the
//! user's plugin folder before a plugin has loaded in a child, and an existing path is only
//! replaced when this entry's own `Record` lists it.

use std::collections::HashMap;
use std::ffi::{CString, OsString};
use std::fmt;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::archive::{self, ArchiveRef, Role, SafeMember, Wanted};
use super::download::{self, Download};
use super::format::Format;
use super::manifest::{Catalog, Entry, Install, InstallKind, InstallTo, Validated};
use super::probe::{self, ProbeResult};
use super::tools::{self, Tool, ToolCtx};

pub(crate) use crate::settings::Record;

/// An archive this big asks the user to confirm before it is downloaded.
pub(crate) const CONFIRM_BYTES: u64 = 200 * 1024 * 1024;
/// Verified archives are kept for an offline re-install, up to this much in total.
pub(crate) const ARCHIVE_CACHE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Free space needed before a download, as a multiple of the archive.
pub(crate) const FREE_SPACE_FACTOR: u64 = 2;

/// Progress the worker reports to the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Step {
    Downloading {
        bytes: u64,
        total: u64,
    },
    Verifying,
    Listing,
    Extracting,
    Probing,
    Placing,
    /// A plugin in the archive was left out, with the reason.
    Skipped(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InstallError {
    Cancelled,
    Failed(String),
}

impl fmt::Display for InstallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InstallError::Cancelled => f.write_str("cancelled"),
            InstallError::Failed(why) => f.write_str(why),
        }
    }
}

impl From<String> for InstallError {
    fn from(why: String) -> Self {
        InstallError::Failed(why)
    }
}

/// Why an install is not even started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Refusal {
    UnknownEntry,
    NoBuildForThisSystem,
    /// There is no download; the button opens this page.
    LinkOnly(String),
    NoFormat,
    GlibcTooOld {
        needs: String,
        have: String,
    },
    MissingTool(Tool),
    NoTargetDir(String),
    /// Another copy of the plugin is installed outside our folder (the distro's).
    InstalledBySystem(PathBuf),
    NoSpace {
        needs: u64,
        have: u64,
    },
    NoDataDir,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::UnknownEntry => f.write_str("this plugin is not in the catalogue"),
            Refusal::NoBuildForThisSystem => f.write_str("there is no build for this system"),
            Refusal::LinkOnly(url) => write!(f, "this plugin can only be downloaded from {url}"),
            Refusal::NoFormat => f.write_str("the catalogue lists no files to install"),
            Refusal::GlibcTooOld { needs, have } => write!(
                f,
                "this build needs glibc {needs} or newer; this system has {have}"
            ),
            Refusal::MissingTool(tool) => {
                write!(f, "needs the {tool} tool, which is not installed")
            }
            Refusal::NoTargetDir(why) => f.write_str(why),
            Refusal::InstalledBySystem(path) => {
                write!(f, "installed by your system at {}", path.display())
            }
            Refusal::NoSpace { needs, have } => write!(
                f,
                "not enough free disk space: needs {} MB, {} MB free",
                needs / 1_000_000,
                have / 1_000_000
            ),
            Refusal::NoDataDir => f.write_str("no data directory found for downloads"),
        }
    }
}

/// Everything `plan_install_in` asks the machine, so tests can answer for it.
#[derive(Clone)]
pub(crate) struct PlanEnv {
    pub clap_dir: Result<PathBuf, String>,
    pub vst3_dir: Result<PathBuf, String>,
    /// `~/.u-he`, for `InstallTo::UHeData`.
    pub uhe_dir: Result<PathBuf, String>,
    /// `<data dir>/slimphonic/web`.
    pub cache_dir: PathBuf,
    pub glibc: String,
    pub missing_tools: Vec<Tool>,
    pub free_bytes: fn(&Path) -> u64,
    /// A `$PATH` for the tools, replacing the real one (tests put fakes there).
    pub tool_path: Option<OsString>,
}

impl PlanEnv {
    pub(crate) fn real() -> Result<Self, Refusal> {
        Ok(PlanEnv {
            clap_dir: Format::Clap.target_dir(),
            vst3_dir: Format::Vst3.target_dir(),
            uhe_dir: data_root(InstallTo::UHeData),
            cache_dir: dirs::data_dir()
                .ok_or(Refusal::NoDataDir)?
                .join("slimphonic")
                .join("web"),
            glibc: system_glibc(),
            missing_tools: tools::available().missing(),
            free_bytes,
            tool_path: None,
        })
    }
}

/// The folder a data-folder target places into.
pub(crate) fn data_root(to: InstallTo) -> Result<PathBuf, String> {
    match to {
        InstallTo::UHeData => Ok(dirs::home_dir()
            .ok_or("no home directory found")?
            .join(".u-he")),
        other => Err(format!("{other:?} is not a data-folder target")),
    }
}

pub(crate) fn system_glibc() -> String {
    // SAFETY: returns a static NUL-terminated string.
    unsafe { std::ffi::CStr::from_ptr(libc::gnu_get_libc_version()) }
        .to_string_lossy()
        .into_owned()
}

/// Free bytes for an unprivileged user on the file system holding `path` (or its nearest
/// existing parent); `u64::MAX` when it cannot be asked, so a failed query never blocks.
pub(crate) fn free_bytes(path: &Path) -> u64 {
    let Some(existing) = path.ancestors().find(|p| p.exists()) else {
        return u64::MAX;
    };
    let Ok(c_path) = CString::new(existing.as_os_str().as_bytes()) else {
        return u64::MAX;
    };
    // SAFETY: `c_path` is a valid C string and `stat` a valid out-pointer.
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) } != 0 {
        return u64::MAX;
    }
    (stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64)
}

/// `"2.31"` is older than `"2.35"`; non-numeric parts count as 0.
pub(crate) fn glibc_older(have: &str, needs: &str) -> bool {
    let parts = |v: &str| -> Vec<u64> { v.split('.').map(|p| p.parse().unwrap_or(0)).collect() };
    parts(have) < parts(needs)
}

#[derive(Debug, Clone)]
pub(crate) struct PlannedInstall {
    pub entry: super::manifest::Entry,
    pub format: Format,
    pub target_dir: PathBuf,
    /// Where this entry's archive, lock file and scratch directories live.
    pub work_dir: PathBuf,
    /// The parent of every entry's work dir: the archive cache.
    pub archive_cache_dir: PathBuf,
    /// Where the entry's data folder goes (`~/.u-he`), when it has one.
    pub data_dir: Option<PathBuf>,
    /// What an earlier install of this entry placed; the only files an install may replace.
    pub previous: Option<Record>,
    pub tool_path: Option<OsString>,
}

pub(crate) fn plan_install_in(
    env: &PlanEnv,
    catalog: &Validated<Catalog>,
    catalog_id: &str,
    installed: &[Record],
    scanned_paths_by_id: &HashMap<String, PathBuf>,
) -> Result<PlannedInstall, Refusal> {
    let entry = catalog.entry(catalog_id).ok_or(Refusal::UnknownEntry)?;
    let install = entry.linux_install().ok_or(Refusal::NoBuildForThisSystem)?;
    if install.kind == InstallKind::ManualLink {
        return Err(Refusal::LinkOnly(
            install.link_url.clone().unwrap_or_default(),
        ));
    }
    let format = Format::chosen_for(entry).ok_or(Refusal::NoFormat)?;
    if let Some(needs) = &install.min_glibc {
        if glibc_older(&env.glibc, needs) {
            return Err(Refusal::GlibcTooOld {
                needs: needs.clone(),
                have: env.glibc.clone(),
            });
        }
    }
    let needed = std::iter::once(Tool::Curl).chain(archive::tools_needed(install.archive));
    if let Some(missing) = needed.into_iter().find(|t| env.missing_tools.contains(t)) {
        return Err(Refusal::MissingTool(missing));
    }
    let target_dir = match format {
        Format::Clap => env.clap_dir.clone(),
        Format::Vst3 => env.vst3_dir.clone(),
    }
    .map_err(Refusal::NoTargetDir)?;
    let data_dir = match &install.data {
        Some(data) => Some(
            match data.install_to {
                InstallTo::UHeData => env.uhe_dir.clone(),
                other => Err(format!("{other:?} is not a data-folder target")),
            }
            .map_err(Refusal::NoTargetDir)?,
        ),
        None => None,
    };
    // A distro copy in another scan root would win the scan's first-wins dedupe and hide ours.
    for id in format.ids(entry) {
        if let Some(path) = scanned_paths_by_id.get(id) {
            if !path.starts_with(&target_dir) {
                return Err(Refusal::InstalledBySystem(path.clone()));
            }
        }
    }
    let size = install.size_bytes.unwrap_or(0);
    let needs = size.saturating_mul(FREE_SPACE_FACTOR);
    let have = (env.free_bytes)(&env.cache_dir);
    if have < needs {
        return Err(Refusal::NoSpace { needs, have });
    }
    Ok(PlannedInstall {
        entry: entry.clone(),
        format,
        target_dir,
        data_dir,
        work_dir: env.cache_dir.join(catalog_id),
        archive_cache_dir: env.cache_dir.clone(),
        previous: installed
            .iter()
            .find(|r| r.catalog_id == catalog_id)
            .cloned(),
        tool_path: env.tool_path.clone(),
    })
}

// ---- the pipeline ---------------------------------------------------------------------

/// One install of one entry at a time: a `create_new` file in its work dir. A lock left by a
/// process that no longer exists is taken over.
struct LockFile(PathBuf);

impl LockFile {
    fn acquire(work_dir: &Path, name: &str) -> Result<Self, String> {
        let path = work_dir.join("install.lock");
        for _ in 0..2 {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(mut file) => {
                    use std::io::Write;
                    let _ = write!(file, "{}", std::process::id());
                    return Ok(LockFile(path));
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let pid: Option<u32> = std::fs::read_to_string(&path)
                        .ok()
                        .and_then(|t| t.trim().parse().ok());
                    let alive = pid.is_some_and(|p| {
                        p == std::process::id() || Path::new(&format!("/proc/{p}")).exists()
                    });
                    if alive {
                        return Err(format!("{name} is already being installed"));
                    }
                    let _ = std::fs::remove_file(&path);
                }
                Err(e) => return Err(format!("{}: {e}", path.display())),
            }
        }
        Err(format!("{name} is already being installed"))
    }
}

impl Drop for LockFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// A data folder this install created, removed unless the install finishes (`.0` cleared).
struct NewDataFolder(Option<PathBuf>);

impl Drop for NewDataFolder {
    fn drop(&mut self) {
        if let Some(dir) = &self.0 {
            let _ = remove_path(dir);
        }
    }
}

/// Deletes a scratch directory on every way out.
struct RemoveOnDrop(PathBuf);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), InstallError> {
    if cancel.load(Ordering::Relaxed) {
        Err(InstallError::Cancelled)
    } else {
        Ok(())
    }
}

/// The file name an archive is cached under: the last URL segment, made filesystem-safe.
pub(crate) fn asset_name(url: &str) -> String {
    let last = url
        .split(['?', '#'])
        .next()
        .and_then(|u| u.rsplit('/').next())
        .unwrap_or("");
    let clean: String = last
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let clean = clean.trim_start_matches('.');
    if clean.is_empty() {
        "download".to_string()
    } else {
        clean.to_string()
    }
}

fn relative(path: &str) -> PathBuf {
    Path::new(path)
        .components()
        .filter(|c| matches!(c, std::path::Component::Normal(_)))
        .collect()
}

fn required<'a, T>(value: &'a Option<T>, what: &str) -> Result<&'a T, InstallError> {
    value
        .as_ref()
        .ok_or_else(|| InstallError::Failed(format!("the catalogue entry has no {what}")))
}

/// Runs the whole pipeline for `plan`. Cancel through `cancel` at any point; nothing is placed
/// in the target folder before the last step starts.
pub(crate) fn install(
    plan: &PlannedInstall,
    cancel: &Arc<AtomicBool>,
    progress: &dyn Fn(Step),
) -> Result<Record, InstallError> {
    let entry: &Entry = &plan.entry;
    let install: &Install = entry
        .linux_install()
        .ok_or_else(|| InstallError::Failed("no build for this system".into()))?;
    let url = required(&install.url, "download URL")?;
    let sha256 = required(&install.sha256, "checksum")?;
    let size = *required(&install.size_bytes, "size")?;

    std::fs::create_dir_all(&plan.work_dir)
        .map_err(|e| format!("{}: {e}", plan.work_dir.display()))?;
    let _lock = LockFile::acquire(&plan.work_dir, &entry.name)?;
    let ctx = ToolCtx {
        path: plan.tool_path.clone(),
        cancel: cancel.clone(),
    };

    let archive_path = plan.work_dir.join(asset_name(url));
    // A verified copy from an earlier install is reused (this also re-installs offline).
    let cached = archive_path.is_file()
        && download::verify_sha256(&archive_path, sha256, entry.rolling_tag).is_ok();
    if !cached {
        let req = Download {
            url,
            dest: &archive_path,
            size_bytes: size,
        };
        download::download(&ctx, &req, &|bytes| {
            progress(Step::Downloading { bytes, total: size })
        })?;
        check_cancel(cancel)?;
        progress(Step::Verifying);
        download::verify_sha256(&archive_path, sha256, entry.rolling_tag)?;
    }

    check_cancel(cancel)?;
    progress(Step::Listing);
    let scratch = plan.work_dir.join(format!("deb-{}", std::process::id()));
    let _scratch_guard = RemoveOnDrop(scratch.clone());
    let archive_ref = ArchiveRef {
        path: &archive_path,
        kind: install.archive,
        scratch: &scratch,
    };
    let members = archive::list_members(&ctx, &archive_ref)?;
    let safe = archive::safe_members(
        &members,
        &Wanted {
            plugins: plan.format.globs(entry),
            companions: &install.companions,
            data: install.data.as_ref().map(|d| d.path.as_str()),
            archive_size: size,
        },
    )?;

    check_cancel(cancel)?;
    progress(Step::Extracting);
    let extract_dir = plan
        .work_dir
        .join(format!("extract-{}", std::process::id()));
    let _extract_guard = RemoveOnDrop(extract_dir.clone());
    let _ = std::fs::remove_dir_all(&extract_dir);
    std::fs::create_dir_all(&extract_dir).map_err(|e| format!("{}: {e}", extract_dir.display()))?;
    archive::extract_members(&ctx, &archive_ref, &safe, &extract_dir)?;

    check_cancel(cancel)?;
    progress(Step::Probing);
    let stage_dir = plan.work_dir.join(format!("stage-{}", std::process::id()));
    let _stage_guard = RemoveOnDrop(stage_dir.clone());
    let _ = std::fs::remove_dir_all(&stage_dir);
    let data = data_placement(plan, &safe, &extract_dir)?;
    // The data folder goes in before the probe: a u-he library finds it, and writes into it
    // as it loads, through the passwd entry's home whatever `$HOME` says, so a probe before
    // would itself create the folder the install then refuses to replace. A folder this call
    // created goes again if the install does not finish; an updated one keeps its new files.
    let mut new_data = NewDataFolder(None);
    let data_dirs = match &data {
        Some(d) => {
            let created = !recorded_data(plan, &d.to);
            let dir = place_data(plan, d)?;
            if created {
                new_data.0 = Some(dir.clone());
            }
            vec![dir]
        }
        None => Vec::new(),
    };
    let library = data.as_ref().map(|d| DataLibrary {
        product: d.to.file_name().map(PathBuf::from).unwrap_or_default(),
        stage_dir: &stage_dir,
    });
    let placements = probe_and_plan(
        plan,
        &safe,
        &extract_dir,
        library.as_ref(),
        cancel,
        progress,
    )?;

    check_cancel(cancel)?;
    progress(Step::Placing);
    let files = place_all(plan, &placements)?;
    new_data.0 = None;
    let version = install.version.clone().unwrap_or_default();
    let record = Record {
        catalog_id: entry.catalog_id.clone(),
        version,
        files: merge_previous(plan, files),
        installed_at: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
        data_dirs: merge_previous_data(plan, data_dirs),
    };

    evict_cache(&plan.archive_cache_dir, &archive_path, ARCHIVE_CACHE_BYTES);
    Ok(record)
}

/// Files an earlier install placed that this one did not replace stay recorded, so an
/// uninstall still removes them.
fn merge_previous(
    plan: &PlannedInstall,
    mut files: Vec<(Format, PathBuf)>,
) -> Vec<(Format, PathBuf)> {
    if let Some(previous) = &plan.previous {
        for old in &previous.files {
            if !files.iter().any(|(_, p)| *p == old.1) {
                files.push(old.clone());
            }
        }
    }
    files
}

fn merge_previous_data(plan: &PlannedInstall, mut dirs: Vec<PathBuf>) -> Vec<PathBuf> {
    if let Some(previous) = &plan.previous {
        for old in &previous.data_dirs {
            if !dirs.contains(old) {
                dirs.push(old.clone());
            }
        }
    }
    dirs
}

/// Did an earlier install of this entry place the data folder `path`?
fn recorded_data(plan: &PlannedInstall, path: &Path) -> bool {
    plan.previous
        .as_ref()
        .is_some_and(|r| r.data_dirs.iter().any(|d| d == path))
}

/// The extracted data folder and where it goes (`<data_dir>/<Name>`), when the entry has one.
fn data_placement(
    plan: &PlannedInstall,
    safe: &[SafeMember],
    extract_dir: &Path,
) -> Result<Option<Placement>, InstallError> {
    let Some(data_dir) = &plan.data_dir else {
        return Ok(None);
    };
    let root = archive::data_root(safe)
        .ok_or_else(|| InstallError::Failed("the download has no data folder".into()))?;
    let from = extract_dir.join(relative(root));
    let name = from.file_name().map(PathBuf::from).unwrap_or_default();
    if !super::manifest::plain_product_name(&name.to_string_lossy()) {
        return Err(InstallError::Failed(format!(
            "the data folder {root:?} has a name this installer refuses"
        )));
    }
    Ok(Some(Placement {
        to: data_dir.join(name),
        from,
        is_dir: true,
    }))
}

/// A data-folder entry's library, staged under its product's name before it is probed:
/// `<stage>/<Name>.clap`, or the bundle `<stage>/<Name>.vst3/Contents/x86_64-linux/<Name>.so`.
/// A copy, never a link: the vendor's installer links into its data folder, which would leave
/// a dangling plugin behind whenever that folder goes.
struct DataLibrary<'a> {
    product: PathBuf,
    stage_dir: &'a Path,
}

impl DataLibrary<'_> {
    /// Copies the extracted library `so` into its staged shape; the staged path and whether it
    /// is a folder.
    fn stage(&self, format: Format, so: &Path) -> Result<(PathBuf, bool), String> {
        let named = |ext: &str| {
            let mut name = self.product.clone().into_os_string();
            name.push(ext);
            name
        };
        match format {
            Format::Clap => {
                let to = self.stage_dir.join(named(".clap"));
                std::fs::create_dir_all(self.stage_dir).map_err(|e| e.to_string())?;
                std::fs::copy(so, &to).map_err(|e| e.to_string())?;
                Ok((to, false))
            }
            Format::Vst3 => {
                let bundle = self.stage_dir.join(named(".vst3"));
                let binary_dir = bundle.join("Contents").join("x86_64-linux");
                std::fs::create_dir_all(&binary_dir).map_err(|e| e.to_string())?;
                std::fs::copy(so, binary_dir.join(named(".so"))).map_err(|e| e.to_string())?;
                Ok((bundle, true))
            }
        }
    }
}

/// Puts the data folder in place. New: copied beside it and renamed in. Already there from
/// this entry's own earlier install: merged file by file, so what the plugin wrote there since
/// (the user's presets) stays. Already there otherwise (the vendor's own installer, or another
/// copy): refused, never replaced.
fn place_data(plan: &PlannedInstall, p: &Placement) -> Result<PathBuf, InstallError> {
    let exists = std::fs::symlink_metadata(&p.to);
    if let Ok(meta) = &exists {
        if !recorded_data(plan, &p.to) {
            return Err(InstallError::Failed(format!(
                "{} already exists and was not installed by Slimphonic (the vendor's own \
                 installer?); remove it first",
                p.to.display()
            )));
        }
        if !meta.is_dir() {
            return Err(InstallError::Failed(format!(
                "{} is not a folder; remove it first",
                p.to.display()
            )));
        }
    }
    if let Some(parent) = p.to.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let result = if exists.is_ok() {
        merge_tree(&p.from, &p.to)
    } else {
        place(p)
    };
    result.map_err(|e| InstallError::Failed(format!("{}: {e}", p.to.display())))?;
    Ok(p.to.clone())
}

/// Copies `from` into the existing folder `to`: each file through a temporary sibling and a
/// rename, files only in `to` left alone. A link found in `to` is never followed: it is
/// replaced like a file.
fn merge_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            match std::fs::symlink_metadata(&target) {
                Ok(m) if m.is_dir() => {}
                Ok(_) => {
                    remove_path(&target)?;
                    std::fs::create_dir(&target)?;
                }
                Err(_) => std::fs::create_dir(&target)?,
            }
            merge_tree(&entry.path(), &target)?;
        } else if kind.is_file() {
            if std::fs::symlink_metadata(&target).is_ok_and(|m| m.is_dir()) {
                remove_path(&target)?;
            }
            let tmp = temp_sibling(&target);
            std::fs::copy(entry.path(), &tmp)?;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
            std::fs::rename(&tmp, &target)?;
        }
    }
    Ok(())
}

/// One file or directory to put in the target folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Placement {
    pub from: PathBuf,
    pub to: PathBuf,
    pub is_dir: bool,
}

/// Probes every plugin hit in a child process and turns the survivors and the companions into
/// placements. A hit that crashes, hangs or is rejected is left out with its reason; no
/// survivor at all is an error.
fn probe_and_plan(
    plan: &PlannedInstall,
    safe: &[SafeMember],
    extract_dir: &Path,
    data_library: Option<&DataLibrary>,
    cancel: &AtomicBool,
    progress: &dyn Fn(Step),
) -> Result<Vec<Placement>, InstallError> {
    let mut placements = Vec::new();
    let mut dropped = Vec::new();
    for hit in archive::hits(safe) {
        check_cancel(cancel)?;
        let mut from = extract_dir.join(relative(&hit.root));
        let mut is_dir = hit.is_dir;
        if let Some(library) = data_library {
            (from, is_dir) = library.stage(plan.format, &from)?;
        }
        let name = from.file_name().map(PathBuf::from).unwrap_or_default();
        match probe_hit(plan.format, &from, is_dir) {
            Ok(()) => placements.push(Placement {
                to: plan.target_dir.join(&name),
                from,
                is_dir,
            }),
            Err(why) => {
                let note = format!("{}: {why}", name.display());
                progress(Step::Skipped(note.clone()));
                dropped.push(note);
            }
        }
    }
    if placements.is_empty() {
        return Err(InstallError::Failed(format!(
            "no usable plugin in the download ({})",
            dropped.join("; ")
        )));
    }
    for m in safe.iter().filter(|m| m.role == Role::Companion) {
        let from = extract_dir.join(relative(&m.path));
        let name = from.file_name().map(PathBuf::from).unwrap_or_default();
        placements.push(Placement {
            to: plan.target_dir.join(name),
            from,
            is_dir: false,
        });
    }
    let mut targets = std::collections::HashSet::new();
    if let Some(twice) = placements.iter().find(|p| !targets.insert(p.to.clone())) {
        return Err(InstallError::Failed(format!(
            "the download holds two files named {}",
            twice.to.file_name().unwrap_or_default().to_string_lossy()
        )));
    }
    Ok(placements)
}

fn probe_hit(format: Format, from: &Path, is_dir: bool) -> Result<(), String> {
    let libraries: Vec<PathBuf> = match (format, is_dir) {
        (Format::Vst3, true) => vec![from.to_path_buf()],
        (Format::Vst3, false) => return Err("a .vst3 must be a bundle folder".into()),
        (Format::Clap, false) => vec![from.to_path_buf()],
        (Format::Clap, true) => std::fs::read_dir(from)
            .map_err(|e| e.to_string())?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("clap") && p.is_file())
            .collect(),
    };
    if libraries.is_empty() {
        return Err("no .clap file inside the folder".into());
    }
    for library in libraries {
        match probe::probe(&library) {
            ProbeResult::Ok(plugins) if !plugins.is_empty() => {}
            ProbeResult::Ok(_) => return Err("it holds no plugins".into()),
            other => return Err(other.to_string()),
        }
    }
    Ok(())
}

/// Puts every placement in the target folder. Refuses first, for all of them, if any would
/// replace something this entry did not itself install; if one fails midway, what this call
/// newly created is removed again.
pub(crate) fn place_all(
    plan: &PlannedInstall,
    placements: &[Placement],
) -> Result<Vec<(Format, PathBuf)>, InstallError> {
    let recorded = |path: &Path| {
        plan.previous
            .as_ref()
            .is_some_and(|r| r.files.iter().any(|(_, p)| p == path))
    };
    for p in placements {
        if let Ok(existing) = std::fs::symlink_metadata(&p.to) {
            if !recorded(&p.to) {
                return Err(InstallError::Failed(format!(
                    "a plugin with this file name is already in {} — remove it first",
                    plan.target_dir.display()
                )));
            }
            if existing.is_dir() != p.is_dir {
                return Err(InstallError::Failed(format!(
                    "{} changed between a file and a folder; uninstall it first",
                    p.to.display()
                )));
            }
        }
    }
    std::fs::create_dir_all(&plan.target_dir)
        .map_err(|e| format!("{}: {e}", plan.target_dir.display()))?;
    let mut created: Vec<&Path> = Vec::new();
    for p in placements {
        let is_new = std::fs::symlink_metadata(&p.to).is_err();
        if let Err(e) = place(p) {
            for path in created {
                let _ = remove_path(path);
            }
            return Err(InstallError::Failed(format!("{}: {e}", p.to.display())));
        }
        if is_new {
            created.push(&p.to);
        }
    }
    Ok(placements
        .iter()
        .map(|p| (plan.format, p.to.clone()))
        .collect())
}

fn temp_sibling(to: &Path) -> PathBuf {
    let mut name = to.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.tmp", std::process::id()));
    to.with_file_name(name)
}

/// Copies to `<name>.<pid>.tmp` beside the destination, then renames it into place: a rename
/// never changes the inode a running process has mapped, where overwriting in place can crash
/// it. A directory replacing a directory is swapped atomically (`RENAME_EXCHANGE`: a plain
/// rename onto a non-empty directory fails) and the old tree removed.
fn place(p: &Placement) -> std::io::Result<()> {
    let tmp = temp_sibling(&p.to);
    let _ = remove_path(&tmp);
    let result = (|| {
        if p.is_dir {
            copy_tree(&p.from, &tmp)?;
            if std::fs::symlink_metadata(&p.to).is_ok() {
                exchange(&tmp, &p.to)?;
                remove_path(&tmp)
            } else {
                std::fs::rename(&tmp, &p.to)
            }
        } else {
            std::fs::copy(&p.from, &tmp)?;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
            std::fs::rename(&tmp, &p.to)
        }
    })();
    if result.is_err() {
        let _ = remove_path(&tmp);
    }
    result
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), &target)?;
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755))?;
        }
    }
    Ok(())
}

/// Atomically swaps two paths.
fn exchange(a: &Path, b: &Path) -> std::io::Result<()> {
    let c = |p: &Path| CString::new(p.as_os_str().as_bytes()).map_err(std::io::Error::other);
    let (a, b) = (c(a)?, c(b)?);
    // SAFETY: both are valid NUL-terminated paths.
    let rc = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            a.as_ptr(),
            libc::AT_FDCWD,
            b.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Removes a file, link or directory tree; a missing path is fine.
fn remove_path(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(_) => Ok(()),
    }
}

// ---- archive cache --------------------------------------------------------------------

/// Deletes the oldest cached archives (`<cache>/<id>/<file>`, never `keep`, never a partial
/// download or a lock) until the rest fit in `limit` bytes.
pub(crate) fn evict_cache(cache_dir: &Path, keep: &Path, limit: u64) {
    let mut files = Vec::new();
    for dir in std::fs::read_dir(cache_dir).into_iter().flatten().flatten() {
        collect_cached_files(&dir.path(), &mut files);
    }
    evict_oldest_first(files, keep, limit);
}

/// A cached file: when it was written, its size, where it is.
pub(crate) type CachedFile = (std::time::SystemTime, u64, PathBuf);

/// The finished files directly in `dir`: not a partial download, not a lock.
pub(crate) fn collect_cached_files(dir: &Path, out: &mut Vec<CachedFile>) {
    for file in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = file.file_name().to_string_lossy().into_owned();
        let Ok(meta) = file.metadata() else { continue };
        if meta.is_file() && !name.ends_with(".part") && !name.ends_with(".lock") {
            let modified = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
            out.push((modified, meta.len(), file.path()));
        }
    }
}

/// Removes the oldest of `files` (never `keep`) until the rest fit in `limit` bytes.
pub(crate) fn evict_oldest_first(mut files: Vec<CachedFile>, keep: &Path, limit: u64) {
    files.sort();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    for (_, len, path) in files {
        if total <= limit {
            break;
        }
        if path != keep && std::fs::remove_file(&path).is_ok() {
            total -= len;
        }
    }
}

// ---- uninstall and sweep --------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UninstallOutcome {
    pub removed: Vec<PathBuf>,
    /// A removed library is loaded in this session; it unloads at the next start.
    pub unloads_at_restart: bool,
}

/// Removes exactly the files `record` lists, refusing while a track or chain uses one.
/// `loaded` says whether this process has a path loaded.
pub(crate) fn uninstall(
    record: &Record,
    paths_in_use: &[PathBuf],
    loaded: impl Fn(Format, &Path) -> bool,
) -> Result<UninstallOutcome, String> {
    let dirs = [Format::Clap, Format::Vst3].map(|f| (f, f.target_dir().ok()));
    let data_roots: Vec<PathBuf> = data_root(InstallTo::UHeData).into_iter().collect();
    uninstall_in(record, paths_in_use, loaded, &dirs, &data_roots)
}

/// `uninstall` with the install folders given. A record comes from the settings file, which
/// may have been edited, so a path outside its format's folder, or a data folder that is not
/// a plainly named folder directly inside one of `data_roots`, is refused, not deleted.
pub(crate) fn uninstall_in(
    record: &Record,
    paths_in_use: &[PathBuf],
    loaded: impl Fn(Format, &Path) -> bool,
    target_dirs: &[(Format, Option<PathBuf>)],
    data_roots: &[PathBuf],
) -> Result<UninstallOutcome, String> {
    for dir in &record.data_dirs {
        let inside = data_roots
            .iter()
            .any(|root| dir.parent() == Some(root.as_path()));
        let plain = dir
            .file_name()
            .is_some_and(|n| super::manifest::plain_product_name(&n.to_string_lossy()));
        if !inside || !plain {
            return Err(format!(
                "{} is not a data folder this app installs; it was not touched",
                dir.display()
            ));
        }
    }
    for (format, path) in &record.files {
        let inside = target_dirs
            .iter()
            .any(|(f, dir)| f == format && dir.as_ref().is_some_and(|d| path.parent() == Some(d)));
        if !inside || path.components().any(|c| c.as_os_str() == "..") {
            return Err(format!(
                "{} is not in an install folder; it was not touched",
                path.display()
            ));
        }
    }
    for (format, path) in &record.files {
        if format.in_use(path, paths_in_use) {
            return Err(format!(
                "{} is used by a track or effect; remove it there first",
                path.file_name().unwrap_or_default().to_string_lossy()
            ));
        }
    }
    let mut outcome = UninstallOutcome {
        removed: Vec::new(),
        unloads_at_restart: false,
    };
    for (format, path) in &record.files {
        outcome.unloads_at_restart |= loaded(*format, path);
        remove_path(path).map_err(|e| format!("{}: {e}", path.display()))?;
        outcome.removed.push(path.clone());
    }
    // After the plugin, so a plugin is never left without its data.
    for dir in &record.data_dirs {
        remove_path(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        outcome.removed.push(dir.clone());
    }
    Ok(outcome)
}

/// Is `name` one of ours: `<anything>.<pid>.tmp`?
pub(crate) fn leftover_pid(name: &str) -> Option<u32> {
    let stem = name.strip_suffix(".tmp")?;
    let (rest, pid) = stem.rsplit_once('.')?;
    if rest.is_empty() || pid.is_empty() || !pid.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    pid.parse().ok()
}

/// At launch: removes `<name>.<pid>.tmp` files and folders an install that died left in the
/// plugin folders. Only names of that exact shape, and not one whose process is still alive.
pub(crate) fn sweep_leftovers(target_dirs: &[PathBuf]) {
    for dir in target_dirs {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(pid) = leftover_pid(&name) else {
                continue;
            };
            let alive = pid != std::process::id() && Path::new(&format!("/proc/{pid}")).exists();
            if !alive {
                let _ = remove_path(&entry.path());
            }
        }
    }
}
