//! The Web tab's session model: the catalogue, one `InstallJob` per entry being installed or
//! removed, and what to show for each entry (`status_of`). The only place the install records
//! in the settings file are written, and the only caller of `rescan_plugins` for an install.
//! The worker thread (`web_catalog/worker.rs`) never touches the app; `poll` is where its
//! replies become session state, once per frame from `update()`. The UI (C7) reads this and
//! calls the methods below, nothing else.
//!
//! `plans/20261009.WebPluginCatalog.md` sections 2.3 and 3.

// The Web tab (C7) is the caller of most of this.
#![allow(dead_code)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::load_safety::LoadWarnings;
use crate::web_catalog::format::Format;
use crate::web_catalog::install::{
    plan_install_in, InstallError, PlanEnv, Record, Refusal, Step, CONFIRM_BYTES,
};
use crate::web_catalog::manifest::{Catalog, Entry, FormatAliases, InstallKind, Validated};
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
    NeedsTool(Tool),
    Busy(&'a JobState),
    /// Installed, but this session loaded the old library; the new one loads at restart.
    RestartToLoad(&'a Record),
    /// Its file stopped the app while loading last time.
    Quarantined,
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

pub(crate) struct WebCatalog {
    pub(crate) catalog: Validated<Catalog>,
    /// VST3-to-CLAP ids of `catalog`, built once: the Browser dedupes every frame.
    aliases: FormatAliases,
    pub(crate) jobs: Vec<InstallJob>,
    /// `settings.web_installed`, kept in step with the file.
    records: Vec<Record>,
    /// Plugin id (CLAP id, VST3 class id as hex) to the file the last scan found it in.
    scanned: HashMap<String, PathBuf>,
    missing_tools: Vec<Tool>,
    quarantined: Vec<PathBuf>,
    /// Events from refusals, handed out by the next `poll`.
    pending_events: Vec<WebEvent>,
    worker: WebCatalogWorker,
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
        Self::with_parts(
            catalog,
            settings::load_web_installed(),
            quarantined,
            tools::available().missing(),
            Box::new(PlanEnv::real),
        )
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
            catalog,
            jobs: Vec::new(),
            records,
            scanned: HashMap::new(),
            missing_tools,
            quarantined,
            pending_events: Vec::new(),
            worker: WebCatalogWorker::new(),
            plan_env,
        }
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
            "A plugin stopped the app while it was loading last time: {}",
            names.join(", ")
        ))
    }

    /// Remembers where each plugin of the latest scan lives.
    /// `available` as the Browser and the pickers list it: a plugin installed in both
    /// formats shows as its CLAP.
    pub(crate) fn displayed_plugins(&self, available: &[AnyPluginInfo]) -> Vec<AnyPluginInfo> {
        dedupe_formats(available, &self.aliases)
    }

    pub(crate) fn set_scanned(&mut self, plugins: &[AnyPluginInfo]) {
        self.scanned = scanned_paths_by_id(plugins);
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

/// Plugin id to file, over the three formats' scans; only the two the catalogue names.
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

fn vst3_class_id_hex(class_id: &[u8; 16]) -> String {
    class_id.iter().map(|b| format!("{b:02x}")).collect()
}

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
        return EntryStatus::LinkOnly(install.link_url.as_deref().unwrap_or(""));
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
                    message = Some(if catalog_id.is_empty() {
                        reason.clone()
                    } else {
                        format!("{}: {reason}", name_of(self, catalog_id))
                    });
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

    /// Removes an installed entry's files, unless a track or effect uses one.
    pub(crate) fn web_uninstall(&mut self, catalog_id: &str) {
        let in_use = self.plugin_paths_in_use();
        self.web_catalog.uninstall(catalog_id, in_use);
    }
}

#[cfg(test)]
mod tests;
