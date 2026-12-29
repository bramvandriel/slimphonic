//! The web catalogue's session model: the catalogue, one `InstallJob` per entry being installed or
//! removed, and what to show for each entry (`status_of`). The only place the install records
//! in the settings file are written, and the only caller of `rescan_plugins` for an install.
//! The worker thread (`web_catalog/worker.rs`) never touches the app; `poll` is where its
//! replies become session state, once per frame from `update()`. The UI (C7) reads this and
//! calls the methods below, nothing else.
//!
//! `plans/20261009.WebPluginCatalog.md` sections 2.3 and 3.

// The Manage plugins dialog and the Browser are the callers of most of this.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use crate::load_safety::LoadWarnings;
use crate::one_shot::{JobPoll, OneShot};
use crate::plugin_format::{PluginFormat, PluginScan};
use crate::plugin_key::PluginKey;
use crate::plugin_library::{is_skipped, Rescan, QUARANTINED_REASON, QUARANTINED_USER_REASON};
use crate::plugin_prefs::PluginPrefs;
use crate::settings::WriteKind;
use crate::texts;
use crate::web_catalog::content::plan_content;
use crate::web_catalog::data_folder::data_root;
use crate::web_catalog::editor_marks::{self, EditorMarks};
use crate::web_catalog::github::refresh_allowed;
use crate::web_catalog::install::{
    plan_install_in, InstallError, KeptFolder, PlanEnv, Record, Refusal, Step, CONFIRM_BYTES,
};
use crate::web_catalog::manifest::{
    Catalog, Entry, FormatAliases, InstallKind, InstallTo, LicenseKind, Snapshot, Validated,
};
use crate::web_catalog::probe::{probe, ProbeResult, Quarantine, QuarantineWatch};
use crate::web_catalog::refresh::{self, Outcome, RefreshSource};
use crate::web_catalog::tools::{self, Tool};
use crate::web_catalog::worker::{Reply, Request, WebCatalogWorker};
use crate::{settings, AnyPluginInfo, SlimphonicApp};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum JobState {
    Queued,
    Downloading { bytes: u64, total: u64 },
    Verifying,
    Extracting,
    Probing,
    Placing,
    Uninstalling,
    Installed(Record),
    Failed(String),
    Cancelled,
}

impl JobState {
    /// Still running (or waiting to): the entry is busy and takes no new job.
    pub(crate) fn is_active(&self) -> bool {
        !matches!(
            self,
            JobState::Installed(_) | JobState::Failed(_) | JobState::Cancelled
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InstallJob {
    pub(crate) catalog_id: String,
    pub(crate) state: JobState,
    /// Plugins in the archive that were left out, with the reason.
    pub(crate) notes: Vec<String>,
}

/// What a row and the inspector show for one entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EntryStatus<'a> {
    NotInstalled,
    Installed(&'a Record),
    UpdateAvailable {
        installed: &'a Record,
        latest: &'a str,
    },
    /// A copy outside our folder (the distro's) is already scanned.
    InstalledBySystem(PathBuf),
    /// No download; the button opens this page.
    LinkOnly(&'a str),
    /// A link-only entry the user installed themselves: its id is scanned.
    InstalledByUser {
        path: PathBuf,
        version: Option<String>,
    },
    NeedsTool(Tool),
    Busy(&'a JobState),
    /// Installed, but this session loaded the old library; the new one loads at restart.
    RestartToLoad(&'a Record),
    /// Its file stopped the app while loading last time.
    /// With the re-check's reason when it kept the file out.
    Quarantined(Option<&'a str>),
}

/// One entry's picture on its way to a texture.
enum ImageSlot {
    Loading,
    Failed(String),
    /// Decoded on the worker; a texture needs the egui context, which `poll` does not have.
    Decoded(egui::ColorImage),
    Ready(egui::TextureHandle),
}

/// What the inspector shows of an entry's live GitHub numbers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GitHubView {
    pub(crate) live: Option<Snapshot>,
    pub(crate) refresh: RefreshState,
    /// The last Refresh failed: the sentence to show.
    pub(crate) error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RefreshState {
    Ready,
    Fetching,
    /// Refreshed this long ago; the button waits for a day to pass.
    Refreshed(Duration),
}

/// What `poll` tells the app, which owns the status bar and the plugin scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WebEvent {
    Installed {
        catalog_id: String,
    },
    Uninstalled {
        catalog_id: String,
        unloads_at_restart: bool,
        /// Data folders left in place for the user's own files.
        kept: Vec<KeptFolder>,
    },
    Failed {
        catalog_id: String,
        reason: String,
    },
    Cancelled {
        catalog_id: String,
    },
}

/// What an install waits for: the size of a big download, and the URL of a vendor licence
/// not yet accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InstallAsk {
    pub(crate) bytes: Option<u64>,
    pub(crate) licence_url: Option<String>,
}

pub(crate) struct WebCatalog {
    pub(crate) catalog: Validated<Catalog>,
    /// Visibility and categories: the catalogue's lists and the user's own choices.
    pub(crate) prefs: PluginPrefs,
    pub(crate) jobs: Vec<InstallJob>,
    /// `settings.web_installed`, kept in step with the file.
    records: Vec<Record>,
    /// Entry id to the licence URL the user accepted (`settings.accepted_licences`).
    accepted_licences: BTreeMap<String, String>,
    /// Plugin id (CLAP id, VST3 class id as hex) to the file the last scan found it in.
    scanned: HashMap<String, PathBuf>,
    /// The scanned plugins' own versions by id (CLAP descriptors carry one).
    scanned_versions: HashMap<String, String>,
    missing_tools: Vec<Tool>,
    pub(crate) quarantined: Vec<PathBuf>,
    /// The quarantined files the user has not been told about yet (`quarantine_notice`).
    unreported: Vec<PathBuf>,
    /// Why the last re-check (at start-up, or a slot's) kept a file quarantined, for its
    /// row's hover.
    quarantine_why: HashMap<PathBuf, String>,
    /// The re-check of the quarantined files, probing each in a child process.
    pub(crate) recheck: Option<OneShot<Vec<(PathBuf, ProbeResult)>>>,
    recheck_started: bool,
    /// The plugin whose slot asked for the running check: its failure goes to the Status line.
    recheck_asked: Option<String>,
    /// Events from refusals, handed out by the next `poll`.
    pending_events: Vec<WebEvent>,
    worker: WebCatalogWorker,
    /// Entry id to its picture; an entry is asked for once, when its inspector first shows it.
    images: HashMap<String, ImageSlot>,
    /// The numbers a Refresh fetched, kept for the session only.
    live_snapshots: HashMap<String, Snapshot>,
    github_refreshed: HashMap<String, Instant>,
    github_fetching: HashSet<String>,
    github_errors: HashMap<String, String>,
    /// Where the signed catalogue refresh looks; `None` turns it off (tests, no cache folder).
    refresh: Option<RefreshSource>,
    /// The last check: the stamp file's time at start, then each request's.
    refresh_last: Option<SystemTime>,
    refresh_running: bool,
    /// The machine's answers for `plan_install`; tests replace it.
    plan_env: Box<dyn Fn() -> Result<PlanEnv, Refusal>>,
    /// Where a content pack goes (`PlanEnv::content_dir`), and the entries whose pack an
    /// install would fetch now: worked out after each scan, not every frame.
    content_root: Option<PathBuf>,
    content_wanted: HashSet<String>,
    /// Counts every change to what an entry's status is derived from (jobs, records, the scan,
    /// the quarantine, the catalogue), so a view of the statuses is rebuilt only when it moves.
    revision: u64,
}

/// This build's version, the one a manifest's `min_app_version` is compared with.
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Where a scan arms its markers: nowhere in a smoke run, which is a test that `timeout`
/// kills, often mid-scan, and must not quarantine the developer's plugins when it is.
fn scan_quarantine(smoke: bool) -> Option<Quarantine> {
    if smoke {
        None
    } else {
        Quarantine::in_settings()
    }
}

impl WebCatalog {
    /// The embedded catalogue, the saved records and the start-up housekeeping: leftovers of
    /// an install that died are swept (`sweep`; the self-test has not the user's records, so it
    /// sweeps nothing), and the files whose load never finished are noted.
    pub(crate) fn new(warnings: &mut LoadWarnings, sweep: bool) -> Self {
        let embedded = Catalog::embedded(warnings);
        // Tests never read the developer's cache nor reach the network.
        let refresh_source = if cfg!(test) {
            None
        } else {
            RefreshSource::production()
        };
        let catalog = match &refresh_source {
            Some(source) => {
                match refresh::load_cached(source, &embedded.generated_at, APP_VERSION) {
                    Ok(cached) => cached.unwrap_or(embedded),
                    Err(why) => {
                        eprintln!("Web catalogue: {why}; using the built-in one");
                        embedded
                    }
                }
            }
            None => embedded,
        };
        let quarantine = Quarantine::in_settings();
        let quarantined = quarantine
            .as_ref()
            .map_or_else(Vec::new, Quarantine::pending);
        let unreported = quarantine
            .as_ref()
            .map_or_else(Vec::new, Quarantine::unreported);
        if let Some(q) = &quarantine {
            q.mark_reported(&unreported);
        }
        // Dozens of tests build an app; none should sweep the developer's plugin folders.
        let sweep = sweep && !cfg!(test);
        let data_roots = if sweep {
            crate::web_catalog::install::data_roots(&catalog)
        } else {
            Vec::new()
        };
        if sweep {
            crate::web_catalog::install::sweep_leftovers(
                &PluginFormat::catalogue_formats()
                    .filter_map(|f| f.target_dir().ok())
                    .collect::<Vec<_>>(),
                &data_roots,
            );
        }
        let records = settings::load_web_installed();
        let recorded: Vec<PathBuf> = records
            .iter()
            .flat_map(|r| r.data_dirs.iter().cloned())
            .collect();
        for root in &data_roots {
            crate::web_catalog::install::sweep_orphaned_data(root, &recorded);
        }
        let mut web = Self::with_parts(
            catalog,
            records,
            quarantined,
            tools::available().missing(),
            Box::new(PlanEnv::real),
        );
        web.prefs.apply_saved(&settings::load_plugin_prefs());
        web.accepted_licences = settings::load_accepted_licences();
        web.unreported = unreported;
        web.refresh_last = refresh_source.as_ref().and_then(refresh::last_check);
        web.refresh = refresh_source;
        web.install_editor_marks();
        web
    }

    /// Every file a web install placed, as recorded.
    fn web_files(&self) -> Vec<PathBuf> {
        self.records
            .iter()
            .flat_map(|r| r.files.iter().map(|(_, file)| file.clone()))
            .collect()
    }

    /// Makes this thread's editor markers (`editor_marks`) match the records; the editor
    /// markers a crash left are read here, once per start.
    fn install_editor_marks(&self) {
        editor_marks::install(EditorMarks::new(
            scan_quarantine(crate::app_smoke::requested()),
            self.web_files(),
        ));
    }

    /// One status line naming the plugins whose editor crashed while opening last time, or
    /// `None` when there are none.
    pub(crate) fn editor_notice(&self) -> Option<String> {
        let held = editor_marks::held_files();
        let lines: Vec<String> = held
            .iter()
            .map(|file| {
                let name = self
                    .records
                    .iter()
                    .find(|r| r.files.iter().any(|(_, f)| f == file))
                    .and_then(|r| self.catalog.entry(&r.catalog_id))
                    .map(|e| e.name.clone())
                    .unwrap_or_else(|| {
                        file.file_name()
                            .unwrap_or(file.as_os_str())
                            .to_string_lossy()
                            .into_owned()
                    });
                format!(
                    "{name}'s editor crashed while opening last time; press Retry in its \
                     window to try again"
                )
            })
            .collect();
        (!lines.is_empty()).then(|| lines.join("; "))
    }

    pub(crate) fn with_parts(
        catalog: Validated<Catalog>,
        records: Vec<Record>,
        quarantined: Vec<PathBuf>,
        missing_tools: Vec<Tool>,
        plan_env: Box<dyn Fn() -> Result<PlanEnv, Refusal>>,
    ) -> Self {
        WebCatalog {
            prefs: PluginPrefs::from_catalog(&catalog),
            catalog,
            jobs: Vec::new(),
            records,
            accepted_licences: BTreeMap::new(),
            scanned: HashMap::new(),
            scanned_versions: HashMap::new(),
            missing_tools,
            quarantined,
            unreported: Vec::new(),
            quarantine_why: HashMap::new(),
            recheck: None,
            recheck_started: false,
            recheck_asked: None,
            pending_events: Vec::new(),
            worker: WebCatalogWorker::new(),
            images: HashMap::new(),
            live_snapshots: HashMap::new(),
            github_refreshed: HashMap::new(),
            github_fetching: HashSet::new(),
            github_errors: HashMap::new(),
            refresh: None,
            refresh_last: None,
            refresh_running: false,
            plan_env,
            // A test never looks at the developer's own folder.
            content_root: (!cfg!(test))
                .then(|| data_root(InstallTo::SurgeData).ok())
                .flatten(),
            content_wanted: HashSet::new(),
            revision: 0,
        }
    }

    fn find_wanted_content(&mut self) {
        let Some(root) = &self.content_root else {
            return;
        };
        let wanted = |entry: &&Entry| {
            let record = |r: &&Record| r.catalog_id == entry.catalog_id;
            let record = self.records.iter().find(record);
            entry
                .content
                .as_ref()
                .is_some_and(|pack| plan_content(pack, root, record).is_some())
        };
        let plugins = self.catalog.plugins.iter();
        self.content_wanted = plugins
            .filter(wanted)
            .map(|e| e.catalog_id.clone())
            .collect();
    }

    /// What an Install of `entry` would download now.
    pub(crate) fn download_bytes(&self, entry: &Entry) -> Option<u64> {
        entry.download_bytes(self.content_wanted.contains(&entry.catalog_id))
    }

    /// Moves when any entry's status may have changed (see the field).
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    /// A catalogue with no entries, only the given Editor-hidden keys, and the given install
    /// records: what the visibility tests need.
    #[cfg(test)]
    pub(crate) fn for_tests(editor_hidden: &[&str], records: Vec<Record>) -> Self {
        let hidden: Vec<serde_json::Value> = editor_hidden
            .iter()
            .map(|k| serde_json::json!({"key": k, "name": "test"}))
            .collect();
        let text = serde_json::json!({
            "schema_version": 1, "generated_at": "2026-10-10", "min_app_version": "0.7.0",
            "plugins": [], "hidden": hidden,
        })
        .to_string();
        let catalog =
            crate::web_catalog::manifest::validate(&text).expect("a valid test catalogue");
        Self::with_parts(
            catalog,
            records,
            Vec::new(),
            Vec::new(),
            Box::new(|| Err(Refusal::UnknownEntry)),
        )
    }

    /// One status line naming the files quarantined since the last start, or `None` when
    /// there are none; a file that stays quarantined is not announced again. A web-installed
    /// file points at Manage plugins, any other library at Rescan.
    pub(crate) fn quarantine_notice(&self) -> Option<String> {
        const NAMED: usize = 3;
        let (web, own): (Vec<&PathBuf>, Vec<&PathBuf>) = self
            .unreported
            .iter()
            .partition(|p| self.record_for_path(p).is_some());
        let list = |files: &[&PathBuf]| {
            let names: Vec<String> = files
                .iter()
                .map(|p| {
                    p.file_name()
                        .unwrap_or(p.as_os_str())
                        .to_string_lossy()
                        .into_owned()
                })
                .collect();
            let named = names[..names.len().min(NAMED)].join(", ");
            match names.len() {
                n if n <= NAMED => named,
                n => format!("{named} and {} more", n - NAMED),
            }
        };
        let mut sentences = Vec::new();
        match web.len() {
            0 => {}
            1 => sentences.push(format!("A web-installed plugin crashed while loading and was skipped: {}; retry in Manage plugins", list(&web))),
            n => sentences.push(format!("{n} web-installed plugins crashed while loading and were skipped: {}; retry in Manage plugins", list(&web))),
        }
        match own.len() {
            0 => {}
            1 => sentences.push(format!(
                "{} crashed Slimphonic while it was being scanned; it is skipped; press Rescan in Manage plugins to try it again",
                list(&own)
            )),
            n => sentences.push(format!(
                "{n} plugin libraries crashed Slimphonic while they were being scanned: {}; they are skipped; press Rescan in Manage plugins to try them again",
                list(&own)
            )),
        }
        (!sentences.is_empty()).then(|| sentences.join(". "))
    }

    /// Once per run, from the first frame: probes each quarantined file in a child process
    /// off the GUI thread, so a file that loads cleanly now is released (`poll_recheck`).
    /// Never in a smoke run or without a settings folder (`scan_quarantine`).
    pub(crate) fn start_recheck(&mut self, smoke: bool) {
        if std::mem::replace(&mut self.recheck_started, true) {
            return;
        }
        // A library of the user's own waits for Rescan; only web-installed files are re-checked.
        let files: Vec<PathBuf> = self
            .quarantined
            .iter()
            .filter(|f| self.record_for_path(f).is_some())
            .cloned()
            .collect();
        self.spawn_recheck(files, smoke);
    }

    /// A slot's "Rescan and reload": the same check for the quarantined files that hold `path`,
    /// whoever's they are. `false`: nothing was started (a check runs already).
    pub(crate) fn recheck_file(&mut self, path: &Path, name: &str) -> bool {
        if self.recheck.is_some() {
            return false;
        }
        let holds = |q: &&PathBuf| is_skipped(path, std::slice::from_ref(*q));
        let files = self.quarantined.iter().filter(holds).cloned().collect();
        self.spawn_recheck(files, crate::app_smoke::requested());
        self.recheck_asked = self.recheck.is_some().then(|| name.to_string());
        self.recheck.is_some()
    }

    fn spawn_recheck(&mut self, files: Vec<PathBuf>, smoke: bool) {
        if files.is_empty() || scan_quarantine(smoke).is_none() {
            return;
        }
        let job = OneShot::spawn("quarantine-recheck", move || {
            files
                .into_iter()
                .map(|f| {
                    let result = probe(&f);
                    (f, result)
                })
                .collect()
        });
        match job {
            Ok(job) => self.recheck = Some(job),
            Err(why) => eprintln!("Web catalogue: {why}"),
        }
    }

    /// Takes in the finished re-check: a file that probed clean loses its marker and leaves
    /// `quarantined`; the others keep the probe's words for their rows. `Some((released,
    /// still quarantined, the Status line of a failed check the user asked for))` once, when
    /// the job ends.
    pub(crate) fn poll_recheck(&mut self) -> Option<(usize, usize, Option<String>)> {
        let results = match self.recheck.as_ref()?.poll() {
            JobPoll::Pending => return None,
            JobPoll::Lost => Vec::new(),
            JobPoll::Done(results) => results,
        };
        self.recheck = None;
        self.revision += 1;
        let quarantine = Quarantine::in_settings();
        let mut released = 0;
        let (asked, mut found) = (std::mem::take(&mut self.recheck_asked), None);
        for (file, result) in results {
            if !self.quarantined.contains(&file) {
                continue; // The user pressed Try again meanwhile.
            }
            if matches!(result, ProbeResult::Ok(_)) {
                if let Some(q) = &quarantine {
                    q.clear(&file);
                }
                self.quarantined.retain(|q| *q != file);
                self.quarantine_why.remove(&file);
                released += 1;
            } else {
                found = asked.as_ref().map(|name| {
                    let key = "plugin_manager.quarantined_slot_checked";
                    let line = texts::fill(key, &[("why", &result)]);
                    format!("{name}: {line}")
                });
                self.quarantine_why.insert(file, result.to_string());
            }
        }
        Some((released, self.quarantined.len(), found))
    }

    /// Every plugin of every format and the files that could not be loaded, the one scan
    /// chain (start-up and every rescan).
    /// A library has its quarantine marker armed only while that library itself loads (a
    /// bundled plugin never), so a crash marks the one file it happened in and the next start
    /// leaves only that one out; a file already quarantined is not loaded at all.
    pub(crate) fn scan_plugins(&self) -> PluginScan {
        self.scan_plugins_into(scan_quarantine(crate::app_smoke::requested()).as_ref())
    }

    /// `scan_plugins` with its markers in `quarantine` (`None`: arms nothing).
    pub(crate) fn scan_plugins_into(&self, quarantine: Option<&Quarantine>) -> PluginScan {
        let watch = quarantine.map(|q| {
            QuarantineWatch::new(
                q,
                self.records
                    .iter()
                    .flat_map(|r| &r.files)
                    .map(|(_, file)| file.clone()),
            )
        });
        let arm = |library: &Path| watch.as_ref().and_then(|w| w.arm(library));
        let mut scan = crate::scan_all_plugins(&crate::plugin_library::ScanSafety {
            skip: &self.quarantined,
            arm: &arm,
        });
        for plugin in &mut scan.unloadable {
            if plugin.reason == QUARANTINED_REASON && self.record_for_path(&plugin.path).is_none() {
                plugin.reason = QUARANTINED_USER_REASON.to_string();
            }
            if let Some((_, why)) = self
                .quarantine_why
                .iter()
                .find(|(q, _)| plugin.path.starts_with(q))
            {
                plugin.reason = format!("{}; checked again, it {why}", plugin.reason);
            }
        }
        scan
    }

    /// Rescan: forgets the quarantine of every library the user brought themselves, so the
    /// scan that follows loads them again (and quarantines one that crashes again). A
    /// web-installed file keeps its quarantine until "Try again".
    pub(crate) fn release_user_quarantine(&mut self) {
        let (web, own): (Vec<PathBuf>, Vec<PathBuf>) = std::mem::take(&mut self.quarantined)
            .into_iter()
            .partition(|f| self.record_for_path(f).is_some());
        self.quarantined = web;
        self.quarantine_why.retain(|file, _| !own.contains(file));
        if own.is_empty() {
            return;
        }
        self.revision += 1;
        if let Some(q) = Quarantine::in_settings() {
            for file in &own {
                q.clear(file);
            }
        }
    }

    /// "Try again": forgets the quarantine of the files an entry installed. The caller
    /// rescans, which arms them again.
    pub(crate) fn forget_quarantine(&mut self, catalog_id: &str) {
        let Some(record) = self.records.iter().find(|r| r.catalog_id == catalog_id) else {
            return;
        };
        let files: Vec<PathBuf> = record.files.iter().map(|(_, f)| f.clone()).collect();
        if let Some(q) = Quarantine::in_settings() {
            for file in &files {
                q.clear(file);
            }
        }
        self.revision += 1;
        self.quarantined
            .retain(|q| !files.iter().any(|file| q.starts_with(file)));
        self.quarantine_why
            .retain(|q, _| !files.iter().any(|file| q.starts_with(file)));
        editor_marks::forget(&files);
    }

    /// Whether the web catalogue installed `catalog_id` (it has an install record).
    pub(crate) fn is_recorded(&self, catalog_id: &str) -> bool {
        self.records.iter().any(|r| r.catalog_id == catalog_id)
    }

    /// The install record whose file is `path` or holds it (a VST3's library sits inside its
    /// bundle): what a Browser row's Uninstall acts on.
    pub(crate) fn record_for_path(&self, path: &Path) -> Option<&Record> {
        self.records
            .iter()
            .find(|r| r.files.iter().any(|(_, file)| path.starts_with(file)))
    }

    /// What an Uninstall of `catalog_id` keeps, for its button's hover: `None` when it placed
    /// no data folder.
    pub(crate) fn uninstall_note(&self, catalog_id: &str) -> Option<String> {
        let record = self.records.iter().find(|r| r.catalog_id == catalog_id)?;
        let dirs: Vec<String> = record.data_dirs.iter().map(|d| tilde(d)).collect();
        (!dirs.is_empty())
            .then(|| texts::fill("plugin_manager.uninstall", &[("dir", &dirs.join(", "))]))
    }

    /// Remembers where each plugin of the latest scan lives (`rescan_plugins` calls it).
    /// Returns a notice when plugins installed earlier got their records back.
    pub(crate) fn set_scanned(&mut self, plugins: &[AnyPluginInfo]) -> Option<String> {
        self.revision += 1;
        self.scanned = scanned_paths_by_id(plugins);
        self.scanned_versions = scanned_versions_by_id(plugins);
        let notice = self.adopt_scanned(&install_folders());
        self.find_wanted_content();
        notice
    }

    /// Gives a plugin the web tab installed once, whose record is lost, its record back.
    fn adopt_scanned(&mut self, folders: &InstallFolders) -> Option<String> {
        let adopted = adopt_unrecorded(
            &self.catalog.plugins,
            &self.records,
            &self.scanned,
            &self.scanned_versions,
            folders,
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
        );
        if adopted.is_empty() {
            return None;
        }
        let names: Vec<String> = adopted
            .iter()
            .map(|r| {
                self.catalog
                    .entry(&r.catalog_id)
                    .map_or_else(|| r.catalog_id.clone(), |e| e.name.clone())
            })
            .collect();
        let count = adopted.len();
        self.records.extend(adopted);
        self.revision += 1;
        let failure = self
            .save_records(WriteKind::Automatic)
            .and_then(|event| match event {
                WebEvent::Failed { reason, .. } => Some(reason),
                _ => None,
            });
        let notice = format!(
            "Took back {count} plugin{} installed earlier (records were missing): {}",
            if count == 1 { "" } else { "s" },
            names.join(", ")
        );
        Some(failure.map_or(notice.clone(), |why| format!("{notice}; {why}")))
    }

    pub(crate) fn job_of(&self, catalog_id: &str) -> Option<&InstallJob> {
        self.jobs.iter().find(|j| j.catalog_id == catalog_id)
    }

    pub(crate) fn status_of(&self, catalog_id: &str) -> EntryStatus<'_> {
        let Some(entry) = self.catalog.entry(catalog_id) else {
            return EntryStatus::NotInstalled;
        };
        derive_status(&StatusInputs {
            entry,
            record: self.records.iter().find(|r| r.catalog_id == catalog_id),
            job: self.job_of(catalog_id).map(|j| &j.state),
            scanned: &self.scanned,
            scanned_versions: &self.scanned_versions,
            quarantined: &self.quarantined,
            quarantine_why: &self.quarantine_why,
            missing_tools: &self.missing_tools,
            content_wanted: self.content_wanted.contains(catalog_id),
            is_loaded: &|format, path| format.is_loaded(path),
        })
    }

    /// What the user must answer before this entry installs, if anything: a download past
    /// `CONFIRM_BYTES`, and the vendor licence of a free closed-source entry not yet accepted
    /// at its current URL. The UI asks once for both, then calls `install_confirmed`.
    pub(crate) fn needs_confirmation(&self, catalog_id: &str) -> Option<InstallAsk> {
        let entry = self.catalog.entry(catalog_id)?;
        let bytes = self.download_bytes(entry).filter(|b| *b > CONFIRM_BYTES);
        let licence_url = (entry.license.kind == LicenseKind::FreeClosedSource
            && self.accepted_licences.get(catalog_id) != Some(&entry.license.url))
        .then(|| entry.license.url.clone());
        (bytes.is_some() || licence_url.is_some()).then_some(InstallAsk { bytes, licence_url })
    }

    /// Starts an install (or update). Returns what needs the user's answer first, and then
    /// does nothing; this is the one gate every entry point (Browser rows, Manage plugins,
    /// the inspector, an update) passes.
    pub(crate) fn install(&mut self, catalog_id: &str) -> Option<InstallAsk> {
        if let Some(ask) = self.needs_confirmation(catalog_id) {
            return Some(ask);
        }
        self.install_confirmed(catalog_id, None);
        None
    }

    /// Records that the user accepted the entry's licence at `shown` (the URL the question
    /// offered; the entry's current one when nothing was asked).
    fn accept_licence(&mut self, catalog_id: &str, shown: Option<&str>) {
        let Some(entry) = self.catalog.entry(catalog_id) else {
            return;
        };
        let url = shown.unwrap_or(&entry.license.url);
        if entry.license.kind != LicenseKind::FreeClosedSource
            || self.accepted_licences.get(catalog_id).map(String::as_str) == Some(url)
        {
            return;
        }
        let url = url.to_string();
        self.accepted_licences.insert(catalog_id.to_string(), url);
        if let Err(why) = settings::save_accepted_licences(&self.accepted_licences) {
            self.pending_events.push(WebEvent::Failed {
                catalog_id: catalog_id.to_string(),
                reason: format!("couldn't remember the accepted licence: {why}"),
            });
        }
    }

    /// The install after the user said yes (or nothing needed asking).
    pub(crate) fn install_confirmed(&mut self, catalog_id: &str, shown_licence: Option<&str>) {
        self.accept_licence(catalog_id, shown_licence);
        if self.job_of(catalog_id).is_some_and(|j| j.state.is_active()) {
            return;
        }
        let planned = (self.plan_env)().and_then(|env| {
            plan_install_in(
                &env,
                &self.catalog,
                catalog_id,
                &self.records,
                &self.scanned,
            )
        });
        match planned {
            Ok(plan) => {
                self.set_state(catalog_id, JobState::Queued);
                self.worker.send(Request::Install(Box::new(plan)));
            }
            Err(refusal) => self.fail(catalog_id, refusal.to_string()),
        }
    }

    pub(crate) fn cancel(&mut self, catalog_id: &str) {
        self.worker.cancel(catalog_id);
    }

    /// Removes what the record lists. `paths_in_use` is `plugin_paths_in_use()`.
    pub(crate) fn uninstall(&mut self, catalog_id: &str, paths_in_use: Vec<PathBuf>) {
        if self.job_of(catalog_id).is_some_and(|j| j.state.is_active()) {
            return;
        }
        let Some(record) = self.records.iter().find(|r| r.catalog_id == catalog_id) else {
            return;
        };
        let request = Request::Uninstall {
            record: record.clone(),
            paths_in_use,
            data_roots: crate::web_catalog::install::data_roots(&self.catalog),
        };
        self.set_state(catalog_id, JobState::Uninstalling);
        self.worker.send(request);
    }

    /// The entry's picture as a texture, and why there is none if the fetch failed. The first
    /// call asks the worker for it; until it arrives (or when the entry has none) both are
    /// `None` and the caller draws its placeholder.
    pub(crate) fn image_for(
        &mut self,
        ctx: &egui::Context,
        catalog_id: &str,
    ) -> (Option<egui::TextureHandle>, Option<String>) {
        if !self.images.contains_key(catalog_id) {
            let Some(image) = self
                .catalog
                .entry(catalog_id)
                .and_then(|e| e.image.as_ref())
            else {
                return (None, None);
            };
            let request = Request::FetchImage {
                catalog_id: catalog_id.to_string(),
                url: image.url.clone(),
                expected_sha256: Some(image.sha256.clone()).filter(|s| !s.is_empty()),
            };
            self.images
                .insert(catalog_id.to_string(), ImageSlot::Loading);
            self.worker.send(request);
        }
        if let Some(ImageSlot::Decoded(_)) = self.images.get(catalog_id) {
            if let Some(ImageSlot::Decoded(color)) = self.images.remove(catalog_id) {
                let texture = ctx.load_texture(
                    format!("web-catalog-{catalog_id}"),
                    color,
                    egui::TextureOptions::LINEAR,
                );
                self.images
                    .insert(catalog_id.to_string(), ImageSlot::Ready(texture));
            }
        }
        match self.images.get(catalog_id) {
            Some(ImageSlot::Ready(texture)) => (Some(texture.clone()), None),
            Some(ImageSlot::Failed(reason)) => (None, Some(reason.clone())),
            _ => (None, None),
        }
    }

    /// Whether a picture is on its way (the inspector keeps repainting until it lands).
    pub(crate) fn image_loading(&self, catalog_id: &str) -> bool {
        matches!(self.images.get(catalog_id), Some(ImageSlot::Loading))
    }

    /// The catalogue UI calls this as it draws: the signed catalogue check, at most once a day
    /// (across runs, by the stamp file) and never two at once.
    pub(crate) fn refresh_catalog_if_due(&mut self) {
        let Some(source) = &self.refresh else { return };
        let now = SystemTime::now();
        if self.refresh_running || !refresh::due(self.refresh_last, now) {
            return;
        }
        // Set before the answer: an unreachable server is not asked again every frame.
        self.refresh_last = Some(now);
        self.refresh_running = true;
        self.worker.send(Request::CatalogRefresh {
            source: source.clone(),
            current_generated_at: self.catalog.generated_at.clone(),
        });
    }

    #[cfg(test)]
    pub(crate) fn set_refresh_source(&mut self, source: RefreshSource) {
        self.refresh = Some(source);
        self.refresh_last = None;
    }

    #[cfg(test)]
    pub(crate) fn refresh_running(&self) -> bool {
        self.refresh_running
    }

    /// Applies a check's outcome: only a verified catalogue replaces the one in use, whole.
    fn apply_refresh(&mut self, outcome: Outcome) -> Option<WebEvent> {
        self.refresh_running = false;
        let refused = |why: &str| WebEvent::Failed {
            catalog_id: String::new(),
            reason: format!("Catalogue update refused: {why}"),
        };
        match outcome {
            Outcome::Updated(text) => match crate::web_catalog::manifest::validate(&text) {
                Ok(catalog) => {
                    eprintln!(
                        "Web catalogue: updated to the catalogue of {}",
                        catalog.generated_at
                    );
                    self.prefs.replace_catalog(&catalog);
                    self.catalog = catalog;
                    self.find_wanted_content();
                    self.revision += 1;
                    None
                }
                Err(errors) => Some(refused(&errors.join("; "))),
            },
            Outcome::Refused(why) => Some(refused(&why)),
            Outcome::UpToDate => None,
            Outcome::Unsigned => {
                eprintln!("Web catalogue: no signed catalogue is published; keeping this one");
                None
            }
            Outcome::Unreachable(why) => {
                eprintln!("Web catalogue: couldn't check for a newer catalogue: {why}");
                None
            }
        }
    }

    /// The Refresh button's click: two GitHub calls, unless one ran in the last 24 hours.
    pub(crate) fn refresh_github(&mut self, catalog_id: &str) {
        let Some(github) = self
            .catalog
            .entry(catalog_id)
            .and_then(|e| e.github.as_ref())
        else {
            return;
        };
        let last = self.github_refreshed.get(catalog_id).copied();
        if self.github_fetching.contains(catalog_id) || !refresh_allowed(last, Instant::now()) {
            return;
        }
        let request = Request::GitHubRefresh {
            catalog_id: catalog_id.to_string(),
            owner: github.owner.clone(),
            repo: github.repo.clone(),
        };
        self.github_errors.remove(catalog_id);
        self.github_fetching.insert(catalog_id.to_string());
        self.worker.send(request);
    }

    pub(crate) fn github_view(&self, catalog_id: &str) -> GitHubView {
        let refresh = if self.github_fetching.contains(catalog_id) {
            RefreshState::Fetching
        } else {
            let now = Instant::now();
            match self.github_refreshed.get(catalog_id) {
                Some(&at) if !refresh_allowed(Some(at), now) => {
                    RefreshState::Refreshed(now.saturating_duration_since(at))
                }
                _ => RefreshState::Ready,
            }
        };
        GitHubView {
            live: self.live_snapshots.get(catalog_id).cloned(),
            refresh,
            error: self.github_errors.get(catalog_id).cloned(),
        }
    }

    /// Clears a finished job (its failure was read, or the user closed the row's message).
    pub(crate) fn dismiss(&mut self, catalog_id: &str) {
        self.jobs
            .retain(|j| j.catalog_id != catalog_id || j.state.is_active());
    }

    /// Takes in what the worker said. Writes the install records on a finished install or
    /// uninstall; the caller rescans plugins when an event says the files changed.
    pub(crate) fn poll(&mut self) -> Vec<WebEvent> {
        let mut events = std::mem::take(&mut self.pending_events);
        for reply in self.worker.try_recv_all() {
            match reply {
                Reply::Progress { catalog_id, step } => self.apply_step(&catalog_id, step),
                Reply::Installed(record) => {
                    let catalog_id = record.catalog_id.clone();
                    self.revision += 1;
                    self.records.retain(|r| r.catalog_id != catalog_id);
                    self.records.push(record.clone());
                    self.set_state(&catalog_id, JobState::Installed(record.clone()));
                    events.push(WebEvent::Installed { catalog_id });
                    match self.save_records(WriteKind::User) {
                        Some(failed) => {
                            crate::web_catalog::install::record_unsaved(&record);
                            events.push(failed);
                        }
                        // Saved: the record now covers its data folder, not the marker.
                        None => crate::web_catalog::install::record_saved(&record),
                    }
                }
                Reply::InstallFailed {
                    catalog_id,
                    error: InstallError::Cancelled,
                } => {
                    self.set_state(&catalog_id, JobState::Cancelled);
                    events.push(WebEvent::Cancelled { catalog_id });
                }
                Reply::InstallFailed {
                    catalog_id,
                    error: InstallError::Failed(reason),
                }
                | Reply::UninstallFailed { catalog_id, reason } => {
                    self.set_state(&catalog_id, JobState::Failed(reason.clone()));
                    events.push(WebEvent::Failed { catalog_id, reason });
                }
                Reply::Uninstalled {
                    catalog_id,
                    outcome,
                } => {
                    // While the record still names the files.
                    self.forget_quarantine(&catalog_id);
                    self.records.retain(|r| r.catalog_id != catalog_id);
                    self.jobs.retain(|j| j.catalog_id != catalog_id);
                    events.push(WebEvent::Uninstalled {
                        catalog_id,
                        unloads_at_restart: outcome.unloads_at_restart,
                        kept: outcome.kept,
                    });
                    events.extend(self.save_records(WriteKind::User));
                }
                Reply::Image {
                    catalog_id,
                    width,
                    height,
                    rgba,
                } => {
                    let slot = if rgba.len() == width as usize * height as usize * 4 {
                        let size = [width as usize, height as usize];
                        ImageSlot::Decoded(egui::ColorImage::from_rgba_unmultiplied(size, &rgba))
                    } else {
                        ImageSlot::Failed("the picture came back damaged".into())
                    };
                    self.images.insert(catalog_id, slot);
                }
                Reply::ImageFailed { catalog_id, reason } => {
                    self.images.insert(catalog_id, ImageSlot::Failed(reason));
                }
                Reply::GitHub {
                    catalog_id,
                    snapshot,
                } => {
                    self.github_fetching.remove(&catalog_id);
                    self.github_refreshed
                        .insert(catalog_id.clone(), Instant::now());
                    self.live_snapshots.insert(catalog_id, snapshot);
                }
                Reply::GitHubFailed { catalog_id, reason } => {
                    self.github_fetching.remove(&catalog_id);
                    self.github_errors.insert(catalog_id, reason);
                }
                Reply::CatalogRefresh(outcome) => events.extend(self.apply_refresh(outcome)),
                Reply::Died => {}
            }
        }
        events
    }

    fn save_records(&self, kind: WriteKind) -> Option<WebEvent> {
        editor_marks::set_web_files(self.web_files());
        settings::save_web_installed(&self.records, kind)
            .err()
            .map(|why| WebEvent::Failed {
                catalog_id: String::new(),
                reason: format!("couldn't save the list of installed plugins: {why}"),
            })
    }

    fn apply_step(&mut self, catalog_id: &str, step: Step) {
        if !self.job_of(catalog_id).is_some_and(|j| j.state.is_active()) {
            return;
        }
        let state = match step {
            Step::Downloading { bytes, total } => JobState::Downloading { bytes, total },
            Step::Verifying => JobState::Verifying,
            Step::Listing | Step::Extracting => JobState::Extracting,
            Step::Probing => JobState::Probing,
            Step::Placing => JobState::Placing,
            Step::Skipped(why) => {
                if let Some(job) = self.jobs.iter_mut().find(|j| j.catalog_id == catalog_id) {
                    job.notes.push(why);
                }
                return;
            }
        };
        self.set_state(catalog_id, state);
    }

    fn set_state(&mut self, catalog_id: &str, state: JobState) {
        self.revision += 1;
        match self.jobs.iter_mut().find(|j| j.catalog_id == catalog_id) {
            Some(job) => {
                if !job.state.is_active() {
                    job.notes.clear();
                }
                job.state = state;
            }
            None => self.jobs.push(InstallJob {
                catalog_id: catalog_id.to_string(),
                state,
                notes: Vec::new(),
            }),
        }
    }

    /// A job that never started: shown on the row, and told to the status bar by the next poll.
    fn fail(&mut self, catalog_id: &str, reason: String) {
        self.set_state(catalog_id, JobState::Failed(reason.clone()));
        self.pending_events.push(WebEvent::Failed {
            catalog_id: catalog_id.to_string(),
            reason,
        });
    }
}

/// The plugins to list: one whose alias (its other format, `FormatAliases`) is scanned in a
/// preferred format is left out (CLAP over VST3). Display only; the scan result itself stays
/// whole.
pub(crate) fn dedupe_formats(
    available: &[AnyPluginInfo],
    aliases: &FormatAliases,
) -> Vec<AnyPluginInfo> {
    let keys: std::collections::HashSet<PluginKey> = available.iter().map(|p| p.key()).collect();
    available
        .iter()
        .filter(|p| {
            !aliases.alias(&p.key()).is_some_and(|other| {
                other.format.rank() < p.format().rank() && keys.contains(&other)
            })
        })
        .cloned()
        .collect()
}

/// The scanned plugins of an installed entry that may be dragged onto a track, in the
/// entry's id order. A plugin present in several formats yields the preferred one (the
/// manifest's id lists are index-aligned); a restart-pending, busy or not-installed entry
/// yields none.
pub(crate) fn draggable_plugins(
    entry: &Entry,
    status: &EntryStatus,
    available: &[AnyPluginInfo],
) -> Vec<AnyPluginInfo> {
    if !matches!(
        status,
        EntryStatus::Installed(_)
            | EntryStatus::UpdateAvailable { .. }
            | EntryStatus::InstalledBySystem(_)
            | EntryStatus::InstalledByUser { .. }
    ) {
        return Vec::new();
    }
    let id_lists: Vec<(PluginFormat, &[String])> = PluginFormat::catalogue_formats()
        .map(|format| (format, format.ids(entry)))
        .collect();
    let longest = id_lists.iter().map(|(_, ids)| ids.len()).max().unwrap_or(0);
    let find = |format: PluginFormat, id: &str| {
        available
            .iter()
            .find(|p| p.format() == format && p.key_id() == id)
    };
    (0..longest)
        .filter_map(|i| {
            id_lists
                .iter()
                .find_map(|(format, ids)| ids.get(i).and_then(|id| find(*format, id)))
                .cloned()
        })
        .collect()
}

/// Each scanned plugin's declared version by id, over the formats the catalogue names (a VST3
/// descriptor carries none).
pub(crate) fn scanned_versions_by_id(plugins: &[AnyPluginInfo]) -> HashMap<String, String> {
    let mut found = HashMap::new();
    for plugin in catalogue_scanned(plugins) {
        if !plugin.version().is_empty() {
            found
                .entry(plugin.key_id().into_owned())
                .or_insert_with(|| plugin.version().to_string());
        }
    }
    found
}

/// Plugin id to file, over the formats the catalogue names.
pub(crate) fn scanned_paths_by_id(plugins: &[AnyPluginInfo]) -> HashMap<String, PathBuf> {
    let mut found = HashMap::new();
    for plugin in catalogue_scanned(plugins) {
        found
            .entry(plugin.key_id().into_owned())
            .or_insert_with(|| plugin.path().to_path_buf());
    }
    found
}

/// Where the web tab installs: each format's plugin folder, and each data-folder target's
/// root (`~/.u-he`, the data home).
#[derive(Default)]
pub(crate) struct InstallFolders {
    pub plugins: Vec<(PluginFormat, PathBuf)>,
    pub data: Vec<(InstallTo, PathBuf)>,
}

/// The real install folders. Tests pass their own, so the scans of the developer's real
/// plugin folders never write a record.
fn install_folders() -> InstallFolders {
    if cfg!(test) {
        return InstallFolders::default();
    }
    InstallFolders {
        plugins: PluginFormat::catalogue_formats()
            .filter_map(|f| f.target_dir().ok().map(|dir| (f, dir)))
            .collect(),
        data: [InstallTo::UHeData, InstallTo::XdgData]
            .into_iter()
            .filter_map(|to| data_root(to).ok().map(|dir| (to, dir)))
            .collect(),
    }
}

/// The records to create for catalogue entries that have none yet but whose chosen format's
/// scanned plugin sits directly in that format's install folder, as a file or as a bundle
/// folder (`X.vst3`, `X.clap/`): the web tab put it there (the record was lost). The record
/// lists what an install would have: the file or the whole bundle, and the entry's data
/// folder (`~/.u-he/<Name>`) when it is there, with no file list, so an uninstall keeps that
/// folder and a reinstall may update it. A link-only entry is the user's own install and a
/// plugin anywhere else (`/usr`, a plain subfolder, a link out of the folder) is the
/// system's, so neither is taken. The version is the scanned one, or "unknown", so an update
/// then shows.
pub(crate) fn adopt_unrecorded(
    entries: &[Entry],
    records: &[Record],
    scanned: &HashMap<String, PathBuf>,
    scanned_versions: &HashMap<String, String>,
    folders: &InstallFolders,
    now: u64,
) -> Vec<Record> {
    let mut adopted = Vec::new();
    for entry in entries {
        let manual = entry
            .host_install()
            .is_some_and(|i| i.kind == InstallKind::ManualLink);
        if manual || records.iter().any(|r| r.catalog_id == entry.catalog_id) {
            continue;
        }
        let Some(format) = PluginFormat::chosen_for(entry) else {
            continue;
        };
        let Some((_, dir)) = folders.plugins.iter().find(|(f, _)| *f == format) else {
            continue;
        };
        let Some((id, path)) = format
            .ids(entry)
            .iter()
            .find_map(|id| scanned.get(id).map(|path| (id, path)))
        else {
            continue;
        };
        let Some(placed) = placed_in(format, dir, path) else {
            continue;
        };
        adopted.push(Record {
            catalog_id: entry.catalog_id.clone(),
            version: scanned_versions
                .get(id)
                .cloned()
                .unwrap_or_else(|| "unknown".to_string()),
            files: vec![(format, placed)],
            installed_at: now,
            data_dirs: data_folder_of(entry, &folders.data).into_iter().collect(),
            data_files: None,
            content: None,
        });
    }
    adopted
}

/// What an install placed in `dir` for the scanned library `scanned`: the library itself when
/// it sits directly in `dir`, or the bundle folder directly in `dir` that holds it (named with
/// one of the format's extensions). `None` for anything else. The returned path is spelt
/// under `dir` as given, the way an install records it; the containment check is on the
/// canonical paths, so a link out of the folder is not ours.
fn placed_in(format: PluginFormat, dir: &Path, scanned: &Path) -> Option<PathBuf> {
    let dir_real = crate::platform::fs::canonicalize(dir).ok()?;
    let scanned_real = crate::platform::fs::canonicalize(scanned).ok()?;
    let inside = scanned_real.strip_prefix(&dir_real).ok()?;
    let mut parts = inside.components();
    let top = parts.next()?.as_os_str().to_owned();
    let placed = dir.join(&top);
    if parts.next().is_none() {
        return Some(placed);
    }
    let extensions = format.spec().catalogue.as_ref()?.probe_extensions;
    let named_as_bundle = Path::new(&top)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| extensions.contains(&e));
    let real_folder = std::fs::symlink_metadata(&placed).is_ok_and(|m| m.is_dir());
    (named_as_bundle && real_folder).then_some(placed)
}

/// The entry's data folder (`~/.u-he/<Name>`, `<data home>/<under>/<Name>`) when it exists as
/// a real folder: where an install of the entry would have placed it.
fn data_folder_of(entry: &Entry, roots: &[(InstallTo, PathBuf)]) -> Option<PathBuf> {
    let data = entry.host_install()?.data.as_ref()?;
    let (_, root) = roots.iter().find(|(to, _)| *to == data.install_to)?;
    let root = match (data.install_to, &data.under) {
        (InstallTo::XdgData, Some(under)) => root.join(under),
        (InstallTo::XdgData, None) => return None,
        _ => root.clone(),
    };
    let name = data.path.rsplit('/').next().filter(|n| !n.is_empty())?;
    let folder = root.join(name);
    std::fs::symlink_metadata(&folder)
        .is_ok_and(|m| m.is_dir())
        .then_some(folder)
}

fn catalogue_scanned(plugins: &[AnyPluginInfo]) -> impl Iterator<Item = &AnyPluginInfo> {
    plugins
        .iter()
        .filter(|p| p.format().spec().catalogue.is_some())
}

/// Everything `derive_status` looks at, so each rule is testable on its own.
pub(crate) struct StatusInputs<'a> {
    pub entry: &'a Entry,
    pub record: Option<&'a Record>,
    pub job: Option<&'a JobState>,
    pub scanned: &'a HashMap<String, PathBuf>,
    pub scanned_versions: &'a HashMap<String, String>,
    pub quarantined: &'a [PathBuf],
    pub quarantine_why: &'a HashMap<PathBuf, String>,
    pub missing_tools: &'a [Tool],
    /// An install would fetch the entry's content pack.
    pub content_wanted: bool,
    pub is_loaded: &'a dyn Fn(PluginFormat, &Path) -> bool,
}

pub(crate) fn derive_status<'a>(input: &StatusInputs<'a>) -> EntryStatus<'a> {
    let entry = input.entry;
    if let Some(job) = input.job.filter(|j| j.is_active()) {
        return EntryStatus::Busy(job);
    }
    let install = entry.host_install();
    if let Some(install) = install.filter(|i| i.kind == InstallKind::ManualLink) {
        // Installed by hand (Vital from its own page): the scan knows its id, so the
        // row reads as installed and the page button has nothing left to do.
        let installed = PluginFormat::catalogue_formats()
            .flat_map(|format| format.ids(entry))
            .find_map(|id| {
                input
                    .scanned
                    .get(id)
                    .map(|path| EntryStatus::InstalledByUser {
                        path: path.clone(),
                        version: input.scanned_versions.get(id).cloned(),
                    })
            });
        return installed
            .unwrap_or_else(|| EntryStatus::LinkOnly(install.link_url.as_deref().unwrap_or("")));
    }
    if let Some(record) = input.record {
        let quarantined = record
            .files
            .iter()
            .find_map(|(_, file)| input.quarantined.iter().find(|q| q.starts_with(file)));
        if let Some(file) = quarantined {
            return EntryStatus::Quarantined(input.quarantine_why.get(file).map(String::as_str));
        }
        // Loaded this session but not listed by the rescan: the plugin on disk is not the one
        // in memory. With no ids on record there is nothing to compare, so no claim.
        let waiting_for_restart = record.files.iter().any(|(format, file)| {
            let ids = format.ids(entry);
            (input.is_loaded)(*format, file)
                && !ids.is_empty()
                && !ids.iter().any(|id| input.scanned.contains_key(id))
        });
        if waiting_for_restart {
            return EntryStatus::RestartToLoad(record);
        }
        // Also when the content pack is still to be fetched.
        if let Some(latest) = install
            .and_then(|i| i.version.as_deref())
            .filter(|v| *v != record.version || input.content_wanted)
        {
            return EntryStatus::UpdateAvailable {
                installed: record,
                latest,
            };
        }
        return EntryStatus::Installed(record);
    }
    if let Some(format) = PluginFormat::chosen_for(entry) {
        if let Some(path) = format
            .ids(entry)
            .iter()
            .find_map(|id| input.scanned.get(id))
        {
            return EntryStatus::InstalledBySystem(path.clone());
        }
    }
    if let Some(install) = install {
        let needed = std::iter::once(Tool::Curl)
            .chain(crate::web_catalog::archive::tools_needed(install.archive));
        if let Some(tool) = needed.into_iter().find(|t| input.missing_tools.contains(t)) {
            return EntryStatus::NeedsTool(tool);
        }
    }
    EntryStatus::NotInstalled
}

/// `path` with the home folder written `~`.
fn tilde(path: &Path) -> String {
    let home = crate::web_catalog::install::plugin_home(
        crate::platform::fs::passwd_home(),
        dirs::home_dir(),
    );
    match home.and_then(|h| path.strip_prefix(h).ok().map(Path::to_path_buf)) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

/// The status line after an uninstall: what went, what unloads later, and what was kept.
pub(crate) fn uninstalled_message(
    name: &str,
    unloads_at_restart: bool,
    kept: &[KeptFolder],
) -> String {
    let mut text = format!("Removed {name}");
    for folder in kept {
        let dir = tilde(&folder.dir);
        text += &if folder.untouched {
            format!(
                "; kept {dir} untouched (an older Slimphonic installed it without listing \
                 its files; delete it yourself if you want it gone)"
            )
        } else {
            format!("; kept your presets and settings in {dir}")
        };
    }
    if unloads_at_restart {
        text += "; it unloads when Slimphonic restarts";
    }
    text + "."
}

impl SlimphonicApp {
    /// Once per frame: takes in the worker's replies, rescans after files changed and
    /// reports to the status bar.
    pub(crate) fn poll_web_catalog(&mut self) {
        if let Some((released, still, found)) = self.web_catalog.poll_recheck() {
            if let Some(line) = found {
                self.status.warn(line);
            }
            if released > 0 {
                self.run_busy(|app, _| app.rescan_plugins(Rescan::Changed));
            }
            if released > 0 && still == 0 {
                self.status.info(format!(
                    "{released} plugins skipped after an earlier crash load again"
                ));
            }
        }
        let events = self.web_catalog.poll();
        if events.is_empty() {
            return;
        }
        let name_of = |app: &Self, id: &str| {
            app.web_catalog
                .catalog
                .entry(id)
                .map_or_else(|| id.to_string(), |e| e.name.clone())
        };
        let mut files_changed = false;
        let mut message = None;
        let mut severity = crate::app_state::Severity::Info;
        for event in &events {
            match event {
                WebEvent::Installed { catalog_id } => {
                    files_changed = true;
                    severity = crate::app_state::Severity::Info;
                    message = Some(format!("Installed {}.", name_of(self, catalog_id)));
                }
                WebEvent::Uninstalled {
                    catalog_id,
                    unloads_at_restart,
                    kept,
                } => {
                    files_changed = true;
                    let name = name_of(self, catalog_id);
                    severity = crate::app_state::Severity::Info;
                    message = Some(uninstalled_message(&name, *unloads_at_restart, kept));
                }
                WebEvent::Failed { catalog_id, reason } => {
                    let text = if catalog_id.is_empty() {
                        reason.clone()
                    } else {
                        format!("{}: {reason}", name_of(self, catalog_id))
                    };
                    // The status bar is transient; the terminal keeps the reason.
                    eprintln!("Web catalogue: {text}");
                    severity = crate::app_state::Severity::Error;
                    message = Some(text);
                }
                WebEvent::Cancelled { .. } => {}
            }
        }
        if files_changed {
            self.run_busy(|app, _| app.rescan_plugins(Rescan::Changed));
        }
        if message.is_some() {
            self.status.set(severity, message);
        }
    }

    /// Once, from the first frame: starts the re-check of the quarantined files.
    pub(crate) fn start_quarantine_recheck(&mut self) {
        self.web_catalog
            .start_recheck(crate::app_smoke::requested());
    }

    /// "Try again" on a quarantined entry: forgets the marker and rescans, which arms the
    /// files again, so a second crash quarantines them again.
    pub(crate) fn web_try_again(&mut self, catalog_id: &str) {
        self.web_catalog.forget_quarantine(catalog_id);
        self.run_busy(|app, _| app.rescan_plugins(Rescan::Changed));
    }

    /// Removes an installed entry's files, unless a track or effect uses one.
    pub(crate) fn web_uninstall(&mut self, catalog_id: &str) {
        let in_use = self.plugin_paths_in_use();
        self.web_catalog.uninstall(catalog_id, in_use);
    }
}

// Linux only: most run a fake `curl`, a shell script, or name entries of Linux's catalogue.
#[cfg(all(test, target_os = "linux"))]
mod tests;
