//! The Web tab's session model: the catalogue, one `InstallJob` per entry being installed or
//! removed, and what to show for each entry (`status_of`). The only place the install records
//! in the settings file are written, and the only caller of `rescan_plugins` for an install.
//! The worker thread (`web_catalog/worker.rs`) never touches the app; `poll` is where its
//! replies become session state, once per frame from `update()`. The UI (C7) reads this and
//! calls the methods below, nothing else.
//!
//! `plans/20261009.WebPluginCatalog.md` sections 2.3 and 3.

// The Web tab (C7) is the caller of most of this.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::load_safety::LoadWarnings;
use crate::plugin_key::{vst3_class_id_hex, PluginKey};
use crate::web_catalog::format::Format;
use crate::web_catalog::github::refresh_allowed;
use crate::web_catalog::install::{
    plan_install_in, InstallError, PlanEnv, Record, Refusal, Step, CONFIRM_BYTES,
};
use crate::web_catalog::manifest::{
    Catalog, Entry, FormatAliases, InstallKind, Snapshot, Validated,
};
use crate::web_catalog::probe::Quarantine;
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
    Quarantined,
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
    },
    Failed {
        catalog_id: String,
        reason: String,
    },
    Cancelled {
        catalog_id: String,
    },
}

/// Who hid a plugin from the Browser's lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HiddenBy {
    User,
    Editor,
}

impl HiddenBy {
    /// The last line of a hidden row's hover text.
    pub(crate) fn hover_note(self) -> &'static str {
        match self {
            HiddenBy::User => "Hidden by you.",
            HiddenBy::Editor => "Hidden by the Editor.",
        }
    }
}

pub(crate) struct WebCatalog {
    pub(crate) catalog: Validated<Catalog>,
    /// The catalogue's Editor-hidden keys; keys that do not parse were already refused by
    /// `validate`.
    editor_hidden: HashSet<PluginKey>,
    /// The user's own Hide clicks, and their Unhide of an Editor-hidden plugin
    /// (`settings::HiddenState`, kept in step with the file).
    user_hidden: HashSet<PluginKey>,
    unhidden: HashSet<PluginKey>,
    /// VST3-to-CLAP ids of `catalog`, built once: the Browser dedupes every frame.
    aliases: FormatAliases,
    pub(crate) jobs: Vec<InstallJob>,
    /// `settings.web_installed`, kept in step with the file.
    records: Vec<Record>,
    /// Plugin id (CLAP id, VST3 class id as hex) to the file the last scan found it in.
    scanned: HashMap<String, PathBuf>,
    /// The scanned plugins' own versions by id (CLAP descriptors carry one).
    scanned_versions: HashMap<String, String>,
    missing_tools: Vec<Tool>,
    quarantined: Vec<PathBuf>,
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
    /// The machine's answers for `plan_install`; tests replace it.
    plan_env: Box<dyn Fn() -> Result<PlanEnv, Refusal>>,
}

impl WebCatalog {
    /// The embedded catalogue, the saved records and the start-up housekeeping: leftovers of
    /// an install that died are swept, and the files whose load never finished are noted.
    pub(crate) fn new(warnings: &mut LoadWarnings) -> Self {
        let catalog = Catalog::embedded(warnings);
        let quarantined = Quarantine::in_settings().map_or_else(Vec::new, |q| q.pending());
        // Dozens of tests build an app; none should sweep the developer's plugin folders.
        #[cfg(not(test))]
        crate::web_catalog::install::sweep_leftovers(
            &[Format::Clap, Format::Vst3]
                .map(|f| f.target_dir())
                .into_iter()
                .flatten()
                .collect::<Vec<_>>(),
        );
        let mut web = Self::with_parts(
            catalog,
            settings::load_web_installed(),
            quarantined,
            tools::available().missing(),
            Box::new(PlanEnv::real),
        );
        let saved = settings::load_hidden_plugins();
        web.user_hidden = parse_keys(&saved.hidden);
        web.unhidden = parse_keys(&saved.unhidden);
        web
    }

    pub(crate) fn with_parts(
        catalog: Validated<Catalog>,
        records: Vec<Record>,
        quarantined: Vec<PathBuf>,
        missing_tools: Vec<Tool>,
        plan_env: Box<dyn Fn() -> Result<PlanEnv, Refusal>>,
    ) -> Self {
        WebCatalog {
            aliases: FormatAliases::from_catalog(&catalog),
            editor_hidden: parse_keys(catalog.hidden.iter().map(|h| &h.key)),
            user_hidden: HashSet::new(),
            unhidden: HashSet::new(),
            catalog,
            jobs: Vec::new(),
            records,
            scanned: HashMap::new(),
            scanned_versions: HashMap::new(),
            missing_tools,
            quarantined,
            pending_events: Vec::new(),
            worker: WebCatalogWorker::new(),
            images: HashMap::new(),
            live_snapshots: HashMap::new(),
            github_refreshed: HashMap::new(),
            github_fetching: HashSet::new(),
            github_errors: HashMap::new(),
            plan_env,
        }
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

    /// One status line naming the quarantined files, or `None` when there are none.
    pub(crate) fn quarantine_notice(&self) -> Option<String> {
        if self.quarantined.is_empty() {
            return None;
        }
        let names: Vec<String> = self
            .quarantined
            .iter()
            .map(|p| {
                p.file_name()
                    .unwrap_or(p.as_os_str())
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        Some(format!(
            "{} crashed while loading last time and was not loaded; right-click it in the Web \
             tab to try again",
            names.join(", ")
        ))
    }

    /// Every plugin of the three formats, the one scan chain (start-up and every rescan).
    /// The web-installed files are armed in the quarantine while they load, so a crash inside
    /// one is found at the next start; a file already quarantined is left out. Only these
    /// files: a crash in a plugin the user brought themselves is not ours to quarantine.
    pub(crate) fn scan_plugins(&self) -> Vec<AnyPluginInfo> {
        let quarantine = Quarantine::in_settings();
        let _guards: Vec<_> = quarantine
            .iter()
            .flat_map(|q| {
                self.records
                    .iter()
                    .flat_map(|r| &r.files)
                    .filter(|(_, file)| !self.quarantined.contains(file))
                    .filter_map(|(_, file)| match q.arm(file) {
                        Ok(guard) => Some(guard),
                        // Never block the app on a marker: load without the safety net.
                        Err(why) => {
                            eprintln!("Web catalogue: no quarantine marker: {why}");
                            None
                        }
                    })
            })
            .collect();
        crate::scan_all_plugins(&self.quarantined)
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
        self.quarantined
            .retain(|q| !files.iter().any(|file| q.starts_with(file)));
    }

    /// Remembers where each plugin of the latest scan lives.
    /// `available` as the Browser and the pickers list it: a plugin installed in both
    /// formats shows as its CLAP.
    pub(crate) fn displayed_plugins(&self, available: &[AnyPluginInfo]) -> Vec<AnyPluginInfo> {
        dedupe_formats(available, &self.aliases)
    }

    /// Who hides this plugin, if anyone: the user's list wins, then the Editor's minus the
    /// user's overrides. Listing only: a hidden plugin still loads, drags and plays.
    pub(crate) fn hidden_by(&self, plugin: &AnyPluginInfo) -> Option<HiddenBy> {
        let key = plugin.key();
        if self.user_hidden.contains(&key) {
            Some(HiddenBy::User)
        } else if self.editor_hidden.contains(&key) && !self.unhidden.contains(&key) {
            Some(HiddenBy::Editor)
        } else {
            None
        }
    }

    /// What the pickers offer: `displayed_plugins` without the hidden ones.
    pub(crate) fn visible_plugins(&self, available: &[AnyPluginInfo]) -> Vec<AnyPluginInfo> {
        self.partition_hidden(available).0
    }

    /// The Browser's two lists: the visible plugins and the hidden ones with who hid them,
    /// both in the order of `displayed_plugins`.
    pub(crate) fn partition_hidden(
        &self,
        available: &[AnyPluginInfo],
    ) -> (Vec<AnyPluginInfo>, Vec<(AnyPluginInfo, HiddenBy)>) {
        let mut visible = Vec::new();
        let mut hidden = Vec::new();
        for plugin in self.displayed_plugins(available) {
            match self.hidden_by(&plugin) {
                None => visible.push(plugin),
                Some(by) => hidden.push((plugin, by)),
            }
        }
        (visible, hidden)
    }

    /// Hide or Unhide, saved at once. Unhiding an Editor-hidden plugin records the override;
    /// hiding clears it, so the plugin is hidden by the user from then on.
    pub(crate) fn set_hidden(&mut self, key: &PluginKey, hide: bool) -> Result<(), String> {
        if hide {
            self.user_hidden.insert(key.clone());
            self.unhidden.remove(key);
        } else {
            self.user_hidden.remove(key);
            if self.editor_hidden.contains(key) {
                self.unhidden.insert(key.clone());
            }
        }
        let sorted = |keys: &HashSet<PluginKey>| {
            let mut texts: Vec<String> = keys.iter().map(PluginKey::to_string).collect();
            texts.sort();
            texts
        };
        settings::save_hidden_plugins(&settings::HiddenState {
            hidden: sorted(&self.user_hidden),
            unhidden: sorted(&self.unhidden),
        })
    }

    /// The install record whose file is `path` or holds it (a VST3's library sits inside its
    /// bundle): what a Browser row's Uninstall acts on.
    pub(crate) fn record_for_path(&self, path: &Path) -> Option<&Record> {
        self.records
            .iter()
            .find(|r| r.files.iter().any(|(_, file)| path.starts_with(file)))
    }

    pub(crate) fn set_scanned(&mut self, plugins: &[AnyPluginInfo]) {
        self.scanned = scanned_paths_by_id(plugins);
        self.scanned_versions = scanned_versions_by_id(plugins);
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
            missing_tools: &self.missing_tools,
            is_loaded: &|format, path| format.is_loaded(path),
        })
    }

    /// The download size when it is past `CONFIRM_BYTES`: the UI asks first, then calls
    /// `install_confirmed`.
    pub(crate) fn needs_confirmation(&self, catalog_id: &str) -> Option<u64> {
        let bytes = self
            .catalog
            .entry(catalog_id)?
            .linux_install()?
            .size_bytes?;
        (bytes > CONFIRM_BYTES).then_some(bytes)
    }

    /// Starts an install (or update). Returns the size when it needs the user's confirmation
    /// first, and then does nothing.
    pub(crate) fn install(&mut self, catalog_id: &str) -> Option<u64> {
        if let Some(bytes) = self.needs_confirmation(catalog_id) {
            return Some(bytes);
        }
        self.install_confirmed(catalog_id);
        None
    }

    pub(crate) fn install_confirmed(&mut self, catalog_id: &str) {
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
                    self.records.retain(|r| r.catalog_id != catalog_id);
                    self.records.push(record.clone());
                    self.set_state(&catalog_id, JobState::Installed(record));
                    events.push(WebEvent::Installed { catalog_id });
                    events.extend(self.save_records());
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
                    self.records.retain(|r| r.catalog_id != catalog_id);
                    self.jobs.retain(|j| j.catalog_id != catalog_id);
                    events.push(WebEvent::Uninstalled {
                        catalog_id,
                        unloads_at_restart: outcome.unloads_at_restart,
                    });
                    events.extend(self.save_records());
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
                Reply::Died => {}
            }
        }
        events
    }

    fn save_records(&self) -> Option<WebEvent> {
        settings::save_web_installed(&self.records)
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

/// The keys among `texts`; a hand-edited settings file may hold junk, which is dropped.
fn parse_keys<S: AsRef<str>>(texts: impl IntoIterator<Item = S>) -> HashSet<PluginKey> {
    texts
        .into_iter()
        .filter_map(|t| PluginKey::parse(t.as_ref()))
        .collect()
}

/// The plugins to list: a VST3 whose alias names a scanned CLAP is left out (CLAP is the
/// preferred format). Display only; the scan result itself stays whole.
pub(crate) fn dedupe_formats(
    available: &[AnyPluginInfo],
    aliases: &FormatAliases,
) -> Vec<AnyPluginInfo> {
    let clap_ids: std::collections::HashSet<&str> = available
        .iter()
        .filter_map(|p| match p {
            AnyPluginInfo::Clap(info) => Some(info.plugin_id.as_str()),
            _ => None,
        })
        .collect();
    available
        .iter()
        .filter(|p| match p {
            AnyPluginInfo::Vst3(info) => {
                let id = vst3_class_id_hex(&info.class_id);
                !aliases
                    .clap_id_for(&id)
                    .is_some_and(|c| clap_ids.contains(c))
            }
            _ => true,
        })
        .cloned()
        .collect()
}

/// The scanned plugins of an installed entry that may be dragged onto a track, in the
/// entry's id order. A plugin present in both formats yields its CLAP (the manifest's two
/// id lists are index-aligned); a restart-pending, busy or not-installed entry yields none.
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
    let clap_ids = entry
        .formats
        .clap
        .as_ref()
        .map_or(&[][..], |c| &c.plugin_ids[..]);
    let vst3_ids = entry
        .formats
        .vst3
        .as_ref()
        .map_or(&[][..], |v| &v.class_ids[..]);
    let find_clap = |id: &str| {
        available
            .iter()
            .find(|p| matches!(p, AnyPluginInfo::Clap(c) if c.plugin_id == id))
    };
    let find_vst3 = |id: &str| {
        available
            .iter()
            .find(|p| matches!(p, AnyPluginInfo::Vst3(v) if vst3_class_id_hex(&v.class_id) == id))
    };
    (0..clap_ids.len().max(vst3_ids.len()))
        .filter_map(|i| {
            clap_ids
                .get(i)
                .and_then(|id| find_clap(id))
                .or_else(|| vst3_ids.get(i).and_then(|id| find_vst3(id)))
                .cloned()
        })
        .collect()
}

/// Each scanned CLAP plugin's declared version by id (VST3 descriptors carry none).
pub(crate) fn scanned_versions_by_id(plugins: &[AnyPluginInfo]) -> HashMap<String, String> {
    let mut found = HashMap::new();
    for plugin in plugins {
        if let AnyPluginInfo::Clap(info) = plugin {
            if !info.version.is_empty() {
                found
                    .entry(info.plugin_id.clone())
                    .or_insert_with(|| info.version.clone());
            }
        }
    }
    found
}

/// Plugin id to file, over the three formats' scans; only the two the catalogue names.
pub(crate) fn scanned_paths_by_id(plugins: &[AnyPluginInfo]) -> HashMap<String, PathBuf> {
    let mut found = HashMap::new();
    for plugin in plugins {
        match plugin {
            AnyPluginInfo::Clap(info) => {
                found
                    .entry(info.plugin_id.clone())
                    .or_insert_with(|| info.path.clone());
            }
            AnyPluginInfo::Vst3(info) => {
                let id = vst3_class_id_hex(&info.class_id);
                found.entry(id).or_insert_with(|| info.so_path.clone());
            }
            AnyPluginInfo::Ladspa(_) => {}
        }
    }
    found
}

/// Everything `derive_status` looks at, so each rule is testable on its own.
pub(crate) struct StatusInputs<'a> {
    pub entry: &'a Entry,
    pub record: Option<&'a Record>,
    pub job: Option<&'a JobState>,
    pub scanned: &'a HashMap<String, PathBuf>,
    pub scanned_versions: &'a HashMap<String, String>,
    pub quarantined: &'a [PathBuf],
    pub missing_tools: &'a [Tool],
    pub is_loaded: &'a dyn Fn(Format, &Path) -> bool,
}

pub(crate) fn derive_status<'a>(input: &StatusInputs<'a>) -> EntryStatus<'a> {
    let entry = input.entry;
    if let Some(job) = input.job.filter(|j| j.is_active()) {
        return EntryStatus::Busy(job);
    }
    let install = entry.linux_install();
    if let Some(install) = install.filter(|i| i.kind == InstallKind::ManualLink) {
        // Installed by hand (Vital from its own page): the scan knows its id, so the
        // row reads as installed and the page button has nothing left to do.
        let installed = [Format::Clap, Format::Vst3]
            .iter()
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
        if record
            .files
            .iter()
            .any(|(_, file)| input.quarantined.iter().any(|q| q.starts_with(file)))
        {
            return EntryStatus::Quarantined;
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
        if let Some(latest) = install
            .and_then(|i| i.version.as_deref())
            .filter(|v| *v != record.version)
        {
            return EntryStatus::UpdateAvailable {
                installed: record,
                latest,
            };
        }
        return EntryStatus::Installed(record);
    }
    if let Some(format) = Format::chosen_for(entry) {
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

impl SlimphonicApp {
    /// Once per frame: takes in the worker's replies, rescans after files changed and
    /// reports to the status bar.
    pub(crate) fn poll_web_catalog(&mut self) {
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
        for event in &events {
            match event {
                WebEvent::Installed { catalog_id } => {
                    files_changed = true;
                    message = Some(format!("Installed {}.", name_of(self, catalog_id)));
                }
                WebEvent::Uninstalled {
                    catalog_id,
                    unloads_at_restart,
                } => {
                    files_changed = true;
                    let name = name_of(self, catalog_id);
                    message = Some(if *unloads_at_restart {
                        format!("Removed {name}; it unloads when Slimphonic restarts.")
                    } else {
                        format!("Removed {name}.")
                    });
                }
                WebEvent::Failed { catalog_id, reason } => {
                    let text = if catalog_id.is_empty() {
                        reason.clone()
                    } else {
                        format!("{}: {reason}", name_of(self, catalog_id))
                    };
                    // The status bar is transient; the terminal keeps the reason.
                    eprintln!("Web catalogue: {text}");
                    message = Some(text);
                }
                WebEvent::Cancelled { .. } => {}
            }
        }
        if files_changed {
            self.rescan_plugins();
            self.web_catalog.set_scanned(&self.available_plugins);
        }
        if message.is_some() {
            self.status_message = message;
        }
    }

    /// "Try again" on a quarantined entry: forgets the marker and rescans, which arms the
    /// files again, so a second crash quarantines them again.
    pub(crate) fn web_try_again(&mut self, catalog_id: &str) {
        self.web_catalog.forget_quarantine(catalog_id);
        self.rescan_plugins();
        self.web_catalog.set_scanned(&self.available_plugins);
    }

    /// Removes an installed entry's files, unless a track or effect uses one.
    pub(crate) fn web_uninstall(&mut self, catalog_id: &str) {
        let in_use = self.plugin_paths_in_use();
        self.web_catalog.uninstall(catalog_id, in_use);
    }
}

#[cfg(test)]
mod tests;
