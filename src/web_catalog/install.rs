//! Installing, updating and uninstalling one catalogue entry. Blocking functions for the
//! worker thread; no UI, no threads of their own, no settings writes (the caller stores the
//! returned `Record`).
//!
//! The pipeline, in order (`plans/20261009.WebPluginCatalog.md` section 2.3): refuse early
//! (`plan_install_in`) -> lock -> download -> verify -> list -> `safe_members` -> extract only
//! those -> probe every plugin in a child process -> place -> clean up. Nothing reaches the
//! user's plugin folder before a plugin has loaded in a child, and an existing path is only
//! replaced when this entry's own `Record` lists it. A vendor data folder beside the plugin
//! (u-he's), where the user's own files live too, is `data_folder.rs`'s.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::archive::{self, ArchiveRef, Role, SafeMember, Wanted};
use super::content::{self, ContentPlan};
use super::download::{self, Download};
use super::manifest::{Catalog, Entry, Install, InstallKind, InstallTo, Validated};
use super::probe::{self, ProbeResult};
use super::tools::{self, Tool, ToolCtx};
use crate::platform::fs::{exchange, free_bytes, rename_when_free, set_executable};
use crate::platform::os::Os;
use crate::platform::process;
use crate::plugin_format::{PluginFormat, StagedLibrary};

pub(crate) use super::data_folder::sweep_orphaned_data;
use super::data_folder::{
    data_file_path_ok, merge_previous_data_files, place_data, remove_data_files, write_marker,
    DataMarker,
};
pub(crate) use super::data_folder::{
    data_root, data_roots, plugin_home, record_saved, record_unsaved, KeptFolder,
};
use crate::settings::ContentFolder;
pub(crate) use crate::settings::{DataFile, Record};

/// An archive this big asks the user to confirm before it is downloaded.
pub(crate) const CONFIRM_BYTES: u64 = 200 * 1024 * 1024;
/// Verified archives are kept for an offline re-install, up to this much in total.
pub(crate) const ARCHIVE_CACHE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Free space needed before a download, as a multiple of the archive.
pub(crate) const FREE_SPACE_FACTOR: u64 = 2;
/// For a content pack: the archive, unpacked (1.5 times it), and that again copied across disks.
pub(crate) const CONTENT_SPACE_FACTOR: u64 = 4;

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
    /// Each catalogue format's install folder (`PluginFormat::target_dir`).
    pub target_dirs: Vec<(PluginFormat, Result<PathBuf, String>)>,
    /// `~/.u-he`, for `InstallTo::UHeData`.
    pub uhe_dir: Result<PathBuf, String>,
    /// The data home (`$XDG_DATA_HOME`, else `~/.local/share`), for `InstallTo::XdgData`.
    pub xdg_data_dir: Result<PathBuf, String>,
    /// The local data folder, for `InstallTo::SurgeData`.
    pub content_dir: Result<PathBuf, String>,
    /// `<data dir>/slimphonic/web`.
    pub cache_dir: PathBuf,
    /// `None` where there is no glibc to ask; an unknown version never blocks a build.
    pub glibc: Option<String>,
    pub missing_tools: Vec<Tool>,
    pub free_bytes: fn(&Path) -> u64,
    /// A `$PATH` for the tools, replacing the real one (tests put fakes there).
    pub tool_path: Option<OsString>,
}

impl PlanEnv {
    #[cfg(test)]
    pub(crate) fn set_target_dir(&mut self, format: PluginFormat, dir: Result<PathBuf, String>) {
        self.target_dirs.retain(|(f, _)| *f != format);
        self.target_dirs.push((format, dir));
    }

    fn target_dir(&self, format: PluginFormat) -> Result<PathBuf, String> {
        self.target_dirs
            .iter()
            .find(|(f, _)| *f == format)
            .map_or_else(|| format.target_dir(), |(_, dir)| dir.clone())
    }

    pub(crate) fn real() -> Result<Self, Refusal> {
        Ok(PlanEnv {
            target_dirs: PluginFormat::catalogue_formats()
                .map(|f| (f, f.target_dir()))
                .collect(),
            uhe_dir: data_root(InstallTo::UHeData),
            xdg_data_dir: data_root(InstallTo::XdgData),
            content_dir: data_root(InstallTo::SurgeData),
            cache_dir: dirs::data_dir()
                .ok_or(Refusal::NoDataDir)?
                .join("slimphonic")
                .join("web"),
            glibc: crate::platform::fs::libc_version(),
            missing_tools: tools::available().missing(),
            free_bytes,
            tool_path: None,
        })
    }
}

/// `"2.31"` is older than `"2.35"`; non-numeric parts count as 0.
pub(crate) fn glibc_older(have: &str, needs: &str) -> bool {
    let parts = |v: &str| -> Vec<u64> { v.split('.').map(|p| p.parse().unwrap_or(0)).collect() };
    parts(have) < parts(needs)
}

#[derive(Debug, Clone)]
pub(crate) struct PlannedInstall {
    pub entry: super::manifest::Entry,
    pub format: PluginFormat,
    pub target_dir: PathBuf,
    /// Where this entry's archive, lock file and scratch directories live.
    pub work_dir: PathBuf,
    /// The parent of every entry's work dir: the archive cache.
    pub archive_cache_dir: PathBuf,
    /// Where the entry's data folder goes (`~/.u-he`), when it has one.
    pub data_dir: Option<PathBuf>,
    /// What an earlier install of this entry placed; the only files an install may replace.
    pub previous: Option<Record>,
    /// The content pack to fetch and place too, when the entry has one that is needed.
    pub content: Option<ContentPlan>,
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
    let install = entry.host_install().ok_or(Refusal::NoBuildForThisSystem)?;
    if install.kind == InstallKind::ManualLink {
        return Err(Refusal::LinkOnly(
            install.link_url.clone().unwrap_or_default(),
        ));
    }
    let format = PluginFormat::chosen_for(entry).ok_or(Refusal::NoFormat)?;
    if let Some(needs) = &install.min_glibc {
        if let Some(have) = env.glibc.as_deref().filter(|have| glibc_older(have, needs)) {
            return Err(Refusal::GlibcTooOld {
                needs: needs.clone(),
                have: have.to_string(),
            });
        }
    }
    let previous = installed.iter().find(|r| r.catalog_id == catalog_id);
    let content = match &entry.content {
        Some(pack) => {
            let root = env.content_dir.clone().map_err(Refusal::NoTargetDir)?;
            content::plan_content(pack, &root, previous)
        }
        None => None,
    };
    let needed = std::iter::once(Tool::Curl)
        .chain(archive::tools_needed(install.archive))
        .chain(content.as_ref().map(|_| Tool::Tar));
    if let Some(missing) = needed.into_iter().find(|t| env.missing_tools.contains(t)) {
        return Err(Refusal::MissingTool(missing));
    }
    let target_dir = env.target_dir(format).map_err(Refusal::NoTargetDir)?;
    let data_dir = match &install.data {
        Some(data) => Some(
            match (data.install_to, &data.under) {
                (InstallTo::UHeData, _) => env.uhe_dir.clone(),
                (InstallTo::XdgData, Some(under)) => {
                    env.xdg_data_dir.clone().map(|d| d.join(under))
                }
                (other, _) => Err(format!("{other:?} is not a data-folder target")),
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
    let pack = content.as_ref().map_or(0, |c| c.pack.size_bytes);
    let needs = size
        .saturating_mul(FREE_SPACE_FACTOR)
        .saturating_add(pack.saturating_mul(CONTENT_SPACE_FACTOR));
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
        previous: previous.cloned(),
        content,
        tool_path: env.tool_path.clone(),
    })
}

// ---- the pipeline ---------------------------------------------------------------------

/// One install of one entry at a time: a `create_new` file in its work dir. A lock left by a
/// process that no longer exists is taken over.
pub(crate) struct LockFile(PathBuf);

impl LockFile {
    pub(crate) fn acquire(work_dir: &Path, name: &str) -> Result<Self, String> {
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
                    let alive =
                        pid.is_some_and(|p| p == std::process::id() || process::is_alive(p));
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
        .host_install()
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

    // Both downloads are fetched and checked before anything is placed.
    let pack = plan.content.as_ref().map(|c| &c.pack);
    let total = size + pack.map_or(0, |p| p.size_bytes);
    let fetch = |url: &str, sha256: &str, size_bytes: u64, done: u64| {
        let dest = plan.work_dir.join(asset_name(url));
        // A verified copy from an earlier install is reused (this also re-installs offline).
        let cached =
            dest.is_file() && download::verify_sha256(&dest, sha256, entry.rolling_tag).is_ok();
        if !cached {
            let req = Download {
                url,
                dest: &dest,
                size_bytes,
                hosts: Some(install.kind.asset_hosts()),
            };
            download::download(&ctx, &req, &|bytes| {
                let bytes = done + bytes;
                progress(Step::Downloading { bytes, total })
            })?;
            check_cancel(cancel)?;
            progress(Step::Verifying);
            download::verify_sha256(&dest, sha256, entry.rolling_tag)?;
        }
        Ok::<_, InstallError>(dest)
    };
    let archive_path = fetch(url, sha256, size, 0)?;
    let content_path = match pack {
        Some(p) => Some(fetch(&p.url, &p.sha256, p.size_bytes, size)?),
        None => None,
    };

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
    let content_dir = plan
        .work_dir
        .join(format!("content-{}", std::process::id()));
    let _content_guard = RemoveOnDrop(content_dir.clone());
    let _ = std::fs::remove_dir_all(&content_dir);
    let staged = match (&plan.content, &content_path) {
        (Some(c), Some(path)) => Some((c, c.stage(&ctx, path, &content_dir)?)),
        _ => None,
    };

    check_cancel(cancel)?;
    progress(Step::Probing);
    let stage_dir = plan.work_dir.join(format!("stage-{}", std::process::id()));
    let _stage_guard = RemoveOnDrop(stage_dir.clone());
    let _ = std::fs::remove_dir_all(&stage_dir);
    let data = data_placement(plan, &safe, &extract_dir)?;
    // The data folder goes in before the probe: a u-he library finds it, and writes into it
    // as it loads, through the passwd entry's home whatever `$HOME` says, so a probe before
    // would itself create the folder the install then refuses to replace. A folder this call
    // created goes again if the install does not finish (a marker inside it covers a process
    // that dies: `sweep_orphaned_data`); an updated one keeps its new files.
    let mut new_data = NewDataFolder(None);
    let (data_dirs, data_files) = match &data {
        Some(d) => {
            let placed = place_data(plan, d)?;
            if placed.created {
                new_data.0 = Some(placed.dir.clone());
            }
            (vec![placed.dir], placed.files)
        }
        None => (Vec::new(), Vec::new()),
    };
    let library = data.as_ref().map(|_| DataLibrary {
        data_folder: archive::data_root(&safe).unwrap_or_default(),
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
    // The content goes first: a new folder goes again if the plugin cannot be placed.
    let mut new_content = NewDataFolder(None);
    let mut content = plan.previous.as_ref().and_then(|r| r.content.clone());
    if let Some((c, staged)) = &staged {
        if let Some(placed) = c.place(staged)? {
            new_content.0 = c.replaces.is_none().then(|| c.dir.clone());
            content = Some(placed);
        }
    }
    // A failure here after an update's swap leaves the old figures: that folder then stays
    // until deleted by hand.
    let files = place_all(plan, &placements)?;
    new_data.0 = None;
    new_content.0 = None;
    let version = install.version.clone().unwrap_or_default();
    let data_files = match &data {
        Some(_) => Some(merge_previous_data_files(plan, data_files)),
        None => plan.previous.as_ref().and_then(|r| r.data_files.clone()),
    };
    let record = Record {
        catalog_id: entry.catalog_id.clone(),
        version,
        files: merge_previous(plan, files),
        installed_at: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
        data_dirs: merge_previous_data(plan, data_dirs),
        data_files,
        content,
    };

    evict_cache(&plan.archive_cache_dir, &archive_path, ARCHIVE_CACHE_BYTES);
    Ok(record)
}

/// Files an earlier install placed that this one did not replace stay recorded, so an
/// uninstall still removes them.
fn merge_previous(
    plan: &PlannedInstall,
    mut files: Vec<(PluginFormat, PathBuf)>,
) -> Vec<(PluginFormat, PathBuf)> {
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
/// `<stage>/<Product>.clap`, or the bundle
/// `<stage>/<Product>.vst3/Contents/x86_64-linux/<Product>.so`, the product named by
/// `DataInstall::library_product`. A copy, never a link: the vendor's installer links into its
/// data folder, which would leave a dangling plugin behind whenever that folder goes.
struct DataLibrary<'a> {
    /// The data folder's path in the archive.
    data_folder: &'a str,
    stage_dir: &'a Path,
}

impl DataLibrary<'_> {
    /// Copies the extracted library `so`, at `member` in the archive, into its staged shape;
    /// the staged path and whether it is a folder.
    fn stage(&self, format: PluginFormat, member: &str, so: &Path) -> StagedLibrary {
        let catalogue = format.spec().catalogue.as_ref();
        let stage = catalogue.ok_or("not a catalogue format")?.stage_library;
        let product = super::manifest::DataInstall::library_product(member, self.data_folder);
        stage(self.stage_dir, OsStr::new(&product), so)
    }
}

/// `product` plus `ext`, as a file name.
fn product_named(product: &OsStr, ext: &str) -> OsString {
    let mut name = product.to_os_string();
    name.push(ext);
    name
}

/// CLAP's `CatalogueSpec::stage_library`: the `.so` copied to `<product>.clap`.
pub(crate) fn stage_clap_file(stage_dir: &Path, product: &OsStr, so: &Path) -> StagedLibrary {
    let to = stage_dir.join(product_named(product, ".clap"));
    std::fs::create_dir_all(stage_dir).map_err(|e| e.to_string())?;
    std::fs::copy(so, &to).map_err(|e| e.to_string())?;
    Ok((to, false))
}

/// VST3's `CatalogueSpec::stage_library`: a `<product>.vst3` bundle around the `.so`.
pub(crate) fn stage_vst3_bundle(stage_dir: &Path, product: &OsStr, so: &Path) -> StagedLibrary {
    let bundle = stage_dir.join(product_named(product, ".vst3"));
    let table = crate::plugin_library::bundle_binary(Os::CURRENT);
    let binary_dir = bundle.join(table.subdir);
    std::fs::create_dir_all(&binary_dir).map_err(|e| e.to_string())?;
    let binary_name = match table.extension {
        Some(ext) => product_named(product, &format!(".{ext}")),
        None => product.to_os_string(),
    };
    std::fs::copy(so, binary_dir.join(binary_name)).map_err(|e| e.to_string())?;
    Ok((bundle, true))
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
            (from, is_dir) = library.stage(plan.format, &hit.root, &from)?;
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

fn probe_hit(format: PluginFormat, from: &Path, is_dir: bool) -> Result<(), String> {
    let catalogue = format.spec().catalogue.as_ref();
    let libraries = (catalogue.ok_or("not a catalogue format")?.probe_libraries)(from, is_dir)?;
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
) -> Result<Vec<(PluginFormat, PathBuf)>, InstallError> {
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

pub(super) fn temp_sibling(to: &Path) -> PathBuf {
    let mut name = to.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.tmp", std::process::id()));
    to.with_file_name(name)
}

/// Copies to `<name>.<pid>.tmp` beside the destination, then renames it into place: a rename
/// never changes the inode a running process has mapped, where overwriting in place can crash
/// it.
fn place(p: &Placement) -> std::io::Result<()> {
    let tmp = temp_sibling(&p.to);
    let _ = remove_path(&tmp);
    let result = (|| {
        if p.is_dir {
            copy_tree(&p.from, &tmp)?;
        } else {
            std::fs::copy(&p.from, &tmp)?;
            set_executable(&tmp)?;
        }
        swap_in(&tmp, &p.to)
    })();
    if result.is_err() {
        let _ = remove_path(&tmp);
    }
    result
}

/// Renames `new` to `to`; a failure leaves the old `to` in place. A directory replacing a
/// directory is swapped atomically (`RENAME_EXCHANGE`: a plain rename onto a non-empty directory
/// fails) and the old tree removed. Windows has no such swap and refuses a rename onto a loaded
/// library, so there the old one steps aside first.
pub(super) fn swap_in(new: &Path, to: &Path) -> std::io::Result<()> {
    let steps_aside = match std::fs::symlink_metadata(to) {
        Ok(old) => old.is_dir() || cfg!(windows),
        Err(_) => false,
    };
    if !steps_aside {
        return rename_when_free(new, to);
    }
    // Only the stub (no atomic swap) reports Unsupported; Linux's failures stay errors.
    match exchange(new, to) {
        Ok(()) => remove_path(new),
        Err(e) if e.kind() == std::io::ErrorKind::Unsupported => {
            let old = set_aside(to)?;
            if let Err(e) = rename_when_free(new, to) {
                let _ = rename_when_free(&old, to);
                return Err(e);
            }
            let _ = remove_path(&old);
            Ok(())
        }
        Err(e) => Err(e),
    }
}

/// Renames `path` to a free `<name>.<n>.<pid>.tmp` beside it, which no scan reads and
/// `sweep_leftovers` removes. Windows renames a loaded library but does not delete it, so an
/// earlier one may still be there; `place`'s own temp name is never taken.
fn set_aside(path: &Path) -> std::io::Result<PathBuf> {
    let mut n = 0;
    let aside = loop {
        let mut name = path.file_name().unwrap_or_default().to_os_string();
        name.push(format!(".{n}"));
        let free = temp_sibling(&path.with_file_name(name));
        if std::fs::symlink_metadata(&free).is_err() {
            break free;
        }
        n += 1;
    };
    std::fs::rename(path, &aside)?;
    Ok(aside)
}

pub(super) fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), &target)?;
            set_executable(&target)?;
        }
    }
    Ok(())
}

/// Removes a file, link or directory tree; a missing path is fine.
pub(super) fn remove_path(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(_) => Ok(()),
    }
}

/// `remove_path` for an installed plugin: gone from its place at once, and what the system will
/// not delete yet (a loaded library on Windows) is left aside for the next start's sweep.
fn remove_installed(path: &Path) -> std::io::Result<()> {
    if std::fs::symlink_metadata(path).is_ok() {
        let _ = remove_path(&set_aside(path)?);
    }
    Ok(())
}

// ---- archive cache --------------------------------------------------------------------

/// Deletes the oldest cached archives (`<cache>/<id>/<file>`, never `keep`, never a partial
/// download or a lock) until the rest fit in `limit` bytes. A partial download untouched for
/// `ORPHAN_PART_AGE` (a stalled download ends within a minute) is an orphan and goes too.
pub(crate) fn evict_cache(cache_dir: &Path, keep: &Path, limit: u64) {
    let mut files = Vec::new();
    for dir in std::fs::read_dir(cache_dir).into_iter().flatten().flatten() {
        collect_cached_files(&dir.path(), &mut files);
        remove_orphaned_parts(&dir.path());
    }
    evict_oldest_first(files, keep, limit);
}

const ORPHAN_PART_AGE: std::time::Duration = std::time::Duration::from_secs(24 * 3600);

fn remove_orphaned_parts(dir: &Path) {
    for file in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let old = file.metadata().ok().is_some_and(|m| {
            m.is_file()
                && m.modified()
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|age| age > ORPHAN_PART_AGE)
        });
        if old && file.file_name().to_string_lossy().ends_with(".part") {
            let _ = std::fs::remove_file(file.path());
        }
    }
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
    /// Data folders left in place because they still hold the user's files.
    pub kept: Vec<KeptFolder>,
}

/// Removes exactly the files `record` lists, refusing while a track or chain uses one.
/// `loaded` says whether this process has a path loaded; `data_roots` is
/// `data_folder::data_roots` of the catalogue in use.
pub(crate) fn uninstall(
    record: &Record,
    paths_in_use: &[PathBuf],
    loaded: impl Fn(PluginFormat, &Path) -> bool,
    data_roots: &[PathBuf],
) -> Result<UninstallOutcome, String> {
    let dirs: Vec<_> = PluginFormat::catalogue_formats()
        .map(|f| (f, f.target_dir().ok()))
        .collect();
    let mut roots = data_roots.to_vec();
    roots.extend(data_root(InstallTo::SurgeData));
    uninstall_in(record, paths_in_use, loaded, &dirs, &roots)
}

/// `uninstall` with the install folders given. A record comes from the settings file, which
/// may have been edited, so a path outside its format's folder, or a data folder that is not
/// a plainly named folder directly inside one of `data_roots`, is refused, not deleted.
pub(crate) fn uninstall_in(
    record: &Record,
    paths_in_use: &[PathBuf],
    loaded: impl Fn(PluginFormat, &Path) -> bool,
    target_dirs: &[(PluginFormat, Option<PathBuf>)],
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
    let folder_names: Vec<&std::ffi::OsStr> = record
        .data_dirs
        .iter()
        .filter_map(|d| d.file_name())
        .collect();
    for file in record.data_files.iter().flatten() {
        if !data_file_path_ok(&file.path, &folder_names) {
            return Err(format!(
                "{} is not a data file this app installs; nothing was touched",
                file.path.display()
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
        kept: Vec::new(),
    };
    for (format, path) in &record.files {
        outcome.unloads_at_restart |= loaded(*format, path);
        remove_installed(path).map_err(|e| format!("{}: {e}", path.display()))?;
        outcome.removed.push(path.clone());
    }
    // After the plugin, so a plugin is never left without its data.
    for dir in &record.data_dirs {
        let name = dir.file_name().unwrap_or_default();
        let files: Option<Vec<(&Path, &str)>> = record.data_files.as_ref().map(|files| {
            files
                .iter()
                .filter_map(|f| Some((f.path.strip_prefix(name).ok()?, f.sha256.as_str())))
                .collect()
        });
        let gone = match &files {
            Some(files) => {
                remove_data_files(dir, files).map_err(|e| format!("{}: {e}", dir.display()))?
            }
            None => std::fs::symlink_metadata(dir).is_err(),
        };
        if gone {
            outcome.removed.push(dir.clone());
            continue;
        }
        if std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
            let marker = DataMarker::Kept {
                catalog_id: record.catalog_id.clone(),
                files_listed: files.is_some(),
            };
            // Best effort: without it a reinstall refuses the folder, which loses nothing.
            let _ = write_marker(dir, &marker);
        }
        outcome.kept.push(KeptFolder {
            dir: dir.clone(),
            untouched: files.is_none(),
        });
    }
    let there = |c: &&ContentFolder| std::fs::symlink_metadata(&c.dir).is_ok();
    if let Some(c) = record.content.as_ref().filter(there) {
        let ours = data_roots.iter().any(|root| content::unchanged(c, root));
        if ours && remove_installed(&c.dir).is_ok() {
            outcome.removed.push(c.dir.clone());
        } else {
            outcome.kept.push(KeptFolder {
                dir: c.dir.clone(),
                untouched: false,
            });
        }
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
/// plugin folders, and `<name>.<pid>.tmp` folders (a data folder's staging copy; a user's file of
/// that shape is not ours) in the data roots. Only names of that exact shape, and not one whose
/// process is still alive.
pub(crate) fn sweep_leftovers(target_dirs: &[PathBuf], data_roots: &[PathBuf]) {
    let folders_only = data_roots.iter().map(|d| (d, true));
    for (dir, folders_only) in target_dirs.iter().map(|d| (d, false)).chain(folders_only) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(pid) = leftover_pid(&name) else {
                continue;
            };
            if folders_only && !entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let alive = pid != std::process::id() && process::is_alive(pid);
            if !alive {
                let _ = remove_path(&entry.path());
            }
        }
    }
}
