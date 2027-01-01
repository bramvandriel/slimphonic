//! The jobs installs, uninstalls, pictures and look-ups run as, each a `OneShot` of its own, so
//! the GUI never waits for a download and a picture never waits for an install. It owns no state
//! of the app: requests go in, replies come out, and the GUI side (`app_web_catalog.rs`) alone
//! writes settings and rescans. Imports no egui.
//!
//! Installs and uninstalls run one at a time, in the order asked; everything else starts at
//! once. A job that panics is reported as its failure.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::install::{self, InstallError, PlannedInstall, Record, Step, UninstallOutcome};
use super::manifest::Snapshot;
use super::refresh::{self, Outcome, RefreshSource};
use super::tools::ToolCtx;
use super::{github, images};
use crate::one_shot::{JobPoll, OneShot};

/// How long `Drop` waits for cancelled jobs to wind down before it lets the threads go.
const DROP_JOIN_LIMIT: Duration = Duration::from_millis(1500);

#[derive(Debug)]
pub(crate) enum Request {
    Install(Box<PlannedInstall>),
    Uninstall {
        record: Record,
        paths_in_use: Vec<PathBuf>,
        /// `data_folder::data_roots` of the catalogue in use.
        data_roots: Vec<PathBuf>,
    },
    /// A picture for the inspector: from the cache or downloaded, decoded to RGBA.
    FetchImage {
        catalog_id: String,
        url: String,
        /// Empty or `None`: the catalogue pins no hash yet, and the file is accepted as it is.
        expected_sha256: Option<String>,
    },
    /// The inspector's Refresh: two unauthenticated GitHub API calls.
    GitHubRefresh {
        catalog_id: String,
        owner: String,
        repo: String,
    },
    /// The signed catalogue refresh (`refresh::fetch_and_check`).
    CatalogRefresh {
        source: RefreshSource,
        /// The `generated_at` of the catalogue in use: only a newer one is taken.
        current_generated_at: String,
    },
}

impl Request {
    /// The entry an install or uninstall is about.
    fn package(&self) -> Option<&str> {
        match self {
            Request::Install(plan) => Some(&plan.entry.catalog_id),
            Request::Uninstall { record, .. } => Some(&record.catalog_id),
            _ => None,
        }
    }
}

/// Every reply names its entry, so the GUI never has to guess which job it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Reply {
    Progress {
        catalog_id: String,
        step: Step,
    },
    Installed(Record),
    InstallFailed {
        catalog_id: String,
        error: InstallError,
    },
    Uninstalled {
        catalog_id: String,
        outcome: UninstallOutcome,
    },
    UninstallFailed {
        catalog_id: String,
        reason: String,
    },
    /// The picture, at most `images::MAX_SIDE` on its long side, as RGBA8.
    Image {
        catalog_id: String,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
    ImageFailed {
        catalog_id: String,
        reason: String,
    },
    GitHub {
        catalog_id: String,
        snapshot: Snapshot,
    },
    /// `reason` is the sentence to show (the rate-limit one included).
    GitHubFailed {
        catalog_id: String,
        reason: String,
    },
    CatalogRefresh(Outcome),
}

struct Running {
    /// The entry of an install or uninstall.
    package: Option<String>,
    cancel: Arc<AtomicBool>,
    /// An install's progress.
    steps: Receiver<Step>,
    job: OneShot<Reply>,
    /// The reply when the job panicked.
    lost: Reply,
}

#[derive(Default)]
pub(crate) struct WebCatalogWorker {
    running: Vec<Running>,
    /// Installs and uninstalls waiting for the one before them.
    queue: VecDeque<(Request, Arc<AtomicBool>)>,
    /// Failures of jobs that could not be started.
    failed: Vec<Reply>,
}

impl WebCatalogWorker {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    /// Whether a job runs or waits.
    pub(crate) fn is_running(&self) -> bool {
        !self.running.is_empty() || !self.queue.is_empty()
    }

    pub(crate) fn send(&mut self, request: Request) {
        let cancel = Arc::new(AtomicBool::new(false));
        if request.package().is_some() && self.package_running() {
            self.queue.push_back((request, cancel));
        } else {
            self.start(request, cancel);
        }
    }

    fn package_running(&self) -> bool {
        self.running.iter().any(|r| r.package.is_some())
    }

    /// Everything the jobs said since the last call; each job's progress before its end.
    pub(crate) fn try_recv_all(&mut self) -> Vec<Reply> {
        let mut replies = Vec::new();
        self.running.retain(|running| {
            // Polled first: a finished job has sent all its steps by then.
            let end = running.job.poll();
            if let Some(catalog_id) = &running.package {
                replies.extend(running.steps.try_iter().map(|step| Reply::Progress {
                    catalog_id: catalog_id.clone(),
                    step,
                }));
            }
            match end {
                JobPoll::Pending => true,
                JobPoll::Done(reply) => {
                    replies.push(reply);
                    false
                }
                JobPoll::Lost => {
                    replies.push(running.lost.clone());
                    false
                }
            }
        });
        while !self.package_running() {
            let Some((request, cancel)) = self.queue.pop_front() else {
                break;
            };
            self.start(request, cancel);
        }
        replies.append(&mut self.failed);
        replies
    }

    /// Asks the install of `catalog_id` to stop; the tools kill their child when they see it.
    pub(crate) fn cancel(&self, catalog_id: &str) {
        let running = self.running.iter().filter_map(|r| {
            let id = r.package.as_deref()?;
            Some((id, &r.cancel))
        });
        let queued = self
            .queue
            .iter()
            .filter_map(|(q, c)| Some((q.package()?, c)));
        for (id, flag) in running.chain(queued) {
            if id == catalog_id {
                flag.store(true, Ordering::Relaxed);
            }
        }
    }

    fn start(&mut self, request: Request, cancel: Arc<AtomicBool>) {
        let package = request.package().map(str::to_string);
        let (send_step, steps) = mpsc::channel();
        let flag = cancel.clone();
        let (name, lost, job): (_, _, Box<dyn FnOnce() -> Reply + Send>) = match request {
            Request::FetchImage {
                catalog_id,
                url,
                expected_sha256,
            } => {
                let lost = Reply::ImageFailed {
                    catalog_id: catalog_id.clone(),
                    reason: "the picture loader crashed".into(),
                };
                let job = move || {
                    let ctx = ToolCtx::new(flag);
                    let result = images::cache_dir()
                        .ok_or_else(|| "there is no cache folder".to_string())
                        .and_then(|dir| {
                            images::fetch(&ctx, &dir, &url, expected_sha256.as_deref())
                        });
                    match result {
                        Ok(image) => Reply::Image {
                            catalog_id,
                            width: image.width,
                            height: image.height,
                            rgba: image.rgba,
                        },
                        Err(reason) => Reply::ImageFailed { catalog_id, reason },
                    }
                };
                ("web-picture", lost, Box::new(job))
            }
            Request::GitHubRefresh {
                catalog_id,
                owner,
                repo,
            } => {
                let lost = Reply::GitHubFailed {
                    catalog_id: catalog_id.clone(),
                    reason: "the GitHub lookup crashed".into(),
                };
                let job = move || {
                    let ctx = ToolCtx::new(flag);
                    let result = images::cache_dir()
                        .and_then(|d| d.parent().map(|p| p.join("github")))
                        .ok_or_else(|| "there is no cache folder".to_string())
                        .and_then(|work| {
                            let now = std::time::SystemTime::now();
                            let today = crate::platform::stdout::local_time(now).date_string();
                            github::fetch_snapshot(&ctx, &work, &catalog_id, &owner, &repo, &today)
                        });
                    match result {
                        Ok(snapshot) => Reply::GitHub {
                            catalog_id,
                            snapshot,
                        },
                        Err(reason) => Reply::GitHubFailed { catalog_id, reason },
                    }
                };
                ("web-github", lost, Box::new(job))
            }
            Request::CatalogRefresh {
                source,
                current_generated_at,
            } => {
                let lost = Reply::CatalogRefresh(Outcome::Unreachable(
                    "the catalogue check crashed".into(),
                ));
                let job = move || {
                    let ctx = ToolCtx {
                        path: source.tool_path.clone(),
                        cancel: flag,
                    };
                    let version = env!("CARGO_PKG_VERSION");
                    let outcome =
                        refresh::fetch_and_check(&ctx, &source, &current_generated_at, version);
                    Reply::CatalogRefresh(outcome)
                };
                ("web-catalogue", lost, Box::new(job))
            }
            Request::Install(plan) => {
                let catalog_id = plan.entry.catalog_id.clone();
                let lost = Reply::InstallFailed {
                    catalog_id: catalog_id.clone(),
                    error: InstallError::Failed("the installer crashed".into()),
                };
                let job = move || {
                    let progress = |step| {
                        let _ = send_step.send(step);
                    };
                    match install::install(&plan, &flag, &progress) {
                        Ok(record) => Reply::Installed(record),
                        Err(error) => Reply::InstallFailed { catalog_id, error },
                    }
                };
                ("web-install", lost, Box::new(job))
            }
            Request::Uninstall {
                record,
                paths_in_use,
                data_roots,
            } => {
                let lost = Reply::UninstallFailed {
                    catalog_id: record.catalog_id.clone(),
                    reason: "the uninstaller crashed".into(),
                };
                let job = move || {
                    let result = install::uninstall(
                        &record,
                        &paths_in_use,
                        |format, path| format.is_loaded(path),
                        &data_roots,
                    );
                    let catalog_id = record.catalog_id;
                    match result {
                        Ok(outcome) => Reply::Uninstalled {
                            catalog_id,
                            outcome,
                        },
                        Err(reason) => Reply::UninstallFailed { catalog_id, reason },
                    }
                };
                ("web-uninstall", lost, Box::new(job))
            }
        };
        match OneShot::spawn(name, job) {
            Ok(job) => self.running.push(Running {
                package,
                cancel,
                steps,
                job,
                lost,
            }),
            Err(why) => {
                eprintln!("Web catalogue: {why}");
                self.failed.push(lost);
            }
        }
    }
}

impl Drop for WebCatalogWorker {
    /// Cancels every job and waits briefly for them: a running curl is killed on cancel, so
    /// this is normally instant. Past the limit a thread is left to finish alone.
    fn drop(&mut self) {
        for running in &self.running {
            running.cancel.store(true, Ordering::Relaxed);
        }
        let deadline = Instant::now() + DROP_JOIN_LIMIT;
        while self
            .running
            .iter()
            .any(|r| matches!(r.job.poll(), JobPoll::Pending))
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
