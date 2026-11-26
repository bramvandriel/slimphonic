//! The thread installs and uninstalls run on, so the GUI never waits for a download. It owns no
//! state of the app: requests go in, replies come out, and the GUI side (`app_web_catalog.rs`)
//! alone writes settings and rescans. Imports no egui.
//!
//! One thread, started with the first request, takes jobs in order. A panic inside a job is
//! caught and reported as that job's failure; if the thread itself dies, every job still
//! pending is reported failed and the next `send` starts a new thread.

use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::install::{self, InstallError, PlannedInstall, Record, Step, UninstallOutcome};
use super::manifest::Snapshot;
use super::refresh::{self, Outcome, RefreshSource};
use super::tools::ToolCtx;
use super::{github, images};

/// How long `Drop` waits for a cancelled job to wind down before it lets the thread go.
const DROP_JOIN_LIMIT: Duration = Duration::from_millis(1500);

pub(crate) const STOPPED_UNEXPECTEDLY: &str = "the installer stopped unexpectedly";

/// The catalogue refresh is a job about no entry; this names its slot in the bookkeeping.
const CATALOGUE_JOB: &str = "catalogue";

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
    Shutdown,
    /// Kills the thread (a panic outside the per-job guard) to test the respawn.
    #[cfg(test)]
    PanicOutsideGuard,
}

/// Jobs of different lanes about one entry run side by side in the bookkeeping: a picture
/// arriving must not end that entry's install, nor a cancel of the install stop the picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Lane {
    Package,
    Image,
    GitHub,
    Catalogue,
}

impl Request {
    /// The catalogue entry a job is about, and its lane; `None` for a request that is no job.
    fn job(&self) -> Option<(Lane, &str)> {
        match self {
            Request::Install(plan) => Some((Lane::Package, &plan.entry.catalog_id)),
            Request::Uninstall { record, .. } => Some((Lane::Package, &record.catalog_id)),
            Request::FetchImage { catalog_id, .. } => Some((Lane::Image, catalog_id)),
            Request::GitHubRefresh { catalog_id, .. } => Some((Lane::GitHub, catalog_id)),
            Request::CatalogRefresh { .. } => Some((Lane::Catalogue, CATALOGUE_JOB)),
            Request::Shutdown => None,
            #[cfg(test)]
            Request::PanicOutsideGuard => Some((Lane::Package, "panic-outside-guard")),
        }
    }

    fn is_uninstall(&self) -> bool {
        matches!(self, Request::Uninstall { .. })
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
    /// The thread ended without being asked to; the jobs it held follow as failures.
    Died,
}

impl Reply {
    /// The entry whose job this reply ends.
    fn terminal(&self) -> Option<(Lane, &str)> {
        match self {
            Reply::Installed(record) => Some((Lane::Package, &record.catalog_id)),
            Reply::InstallFailed { catalog_id, .. }
            | Reply::Uninstalled { catalog_id, .. }
            | Reply::UninstallFailed { catalog_id, .. } => Some((Lane::Package, catalog_id)),
            Reply::Image { catalog_id, .. } | Reply::ImageFailed { catalog_id, .. } => {
                Some((Lane::Image, catalog_id))
            }
            Reply::GitHub { catalog_id, .. } | Reply::GitHubFailed { catalog_id, .. } => {
                Some((Lane::GitHub, catalog_id))
            }
            Reply::CatalogRefresh(_) => Some((Lane::Catalogue, CATALOGUE_JOB)),
            Reply::Progress { .. } | Reply::Died => None,
        }
    }
}

struct Job {
    request: Request,
    cancel: Arc<AtomicBool>,
}

struct Live {
    handle: JoinHandle<()>,
    jobs: Sender<Job>,
    replies: Receiver<Reply>,
}

struct Pending {
    lane: Lane,
    catalog_id: String,
    uninstall: bool,
}

type Cancels = HashMap<(Lane, String), Arc<AtomicBool>>;

pub(crate) struct WebCatalogWorker {
    live: Option<Live>,
    cancels: Cancels,
    /// Jobs sent whose final reply has not been read yet: what a dead thread leaves unanswered.
    pending: Vec<Pending>,
    /// Replies already read off a thread that is gone, handed out by the next `try_recv_all`.
    backlog: Vec<Reply>,
}

impl WebCatalogWorker {
    pub(crate) fn new() -> Self {
        WebCatalogWorker {
            live: None,
            cancels: HashMap::new(),
            pending: Vec::new(),
            backlog: Vec::new(),
        }
    }

    #[cfg(test)]
    /// Whether a thread exists (it starts with the first request).
    pub(crate) fn is_running(&self) -> bool {
        self.live.is_some()
    }

    pub(crate) fn send(&mut self, request: Request) {
        self.reap_if_dead();
        let cancel = Arc::new(AtomicBool::new(false));
        if let Some((lane, id)) = request.job() {
            self.cancels.insert((lane, id.to_string()), cancel.clone());
            self.pending.push(Pending {
                lane,
                catalog_id: id.to_string(),
                uninstall: request.is_uninstall(),
            });
        }
        let live = self.live.get_or_insert_with(spawn);
        if live.jobs.send(Job { request, cancel }).is_err() {
            // The thread ended between the check and the send.
            if let Some(live) = self.live.take() {
                let _ = live.handle.join();
                self.fail_everything(live.replies);
            }
        }
    }

    /// Everything the thread said since the last call, in order.
    pub(crate) fn try_recv_all(&mut self) -> Vec<Reply> {
        self.reap_if_dead();
        std::mem::take(&mut self.backlog)
    }

    /// Asks the job for `catalog_id` to stop; the tools kill their child when they see it.
    pub(crate) fn cancel(&self, catalog_id: &str) {
        if let Some(flag) = self.cancels.get(&(Lane::Package, catalog_id.to_string())) {
            flag.store(true, Ordering::Relaxed);
        }
    }

    /// Reads what the thread has said, and if it is gone, fails every job it still held.
    fn reap_if_dead(&mut self) {
        let Some(live) = &self.live else { return };
        // Asked before draining: everything a finished thread sent is then already queued.
        let dead = live.handle.is_finished();
        while let Ok(reply) = live.replies.try_recv() {
            Self::note(&mut self.pending, &mut self.cancels, &reply);
            self.backlog.push(reply);
        }
        if dead {
            if let Some(live) = self.live.take() {
                let _ = live.handle.join();
                self.fail_everything(live.replies);
            }
        }
    }

    fn fail_everything(&mut self, replies: Receiver<Reply>) {
        while let Ok(reply) = replies.try_recv() {
            Self::note(&mut self.pending, &mut self.cancels, &reply);
            self.backlog.push(reply);
        }
        self.backlog.push(Reply::Died);
        for job in std::mem::take(&mut self.pending) {
            self.cancels.remove(&(job.lane, job.catalog_id.clone()));
            let catalog_id = job.catalog_id;
            let reason = STOPPED_UNEXPECTEDLY.to_string();
            self.backlog.push(match job.lane {
                Lane::Image => Reply::ImageFailed { catalog_id, reason },
                Lane::GitHub => Reply::GitHubFailed { catalog_id, reason },
                Lane::Catalogue => Reply::CatalogRefresh(Outcome::Unreachable(reason)),
                Lane::Package if job.uninstall => Reply::UninstallFailed { catalog_id, reason },
                Lane::Package => Reply::InstallFailed {
                    catalog_id,
                    error: InstallError::Failed(reason),
                },
            });
        }
    }

    fn note(pending: &mut Vec<Pending>, cancels: &mut Cancels, reply: &Reply) {
        if let Some((lane, id)) = reply.terminal() {
            let same = |p: &Pending| p.lane == lane && p.catalog_id == id;
            if let Some(at) = pending.iter().position(same) {
                pending.remove(at);
            }
            if !pending.iter().any(same) {
                cancels.remove(&(lane, id.to_string()));
            }
        }
    }
}

impl Drop for WebCatalogWorker {
    /// Cancels every job and waits briefly for the thread: a running curl is killed on
    /// cancel, so this is normally instant. Past the limit the thread is left to finish alone.
    fn drop(&mut self) {
        for flag in self.cancels.values() {
            flag.store(true, Ordering::Relaxed);
        }
        let Some(live) = self.live.take() else { return };
        let _ = live.jobs.send(Job {
            request: Request::Shutdown,
            cancel: Arc::new(AtomicBool::new(true)),
        });
        let deadline = Instant::now() + DROP_JOIN_LIMIT;
        while !live.handle.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        if live.handle.is_finished() {
            let _ = live.handle.join();
        }
    }
}

fn spawn() -> Live {
    let (jobs, job_rx) = channel::<Job>();
    let (reply_tx, replies) = channel::<Reply>();
    let root = crate::settings::inherit_test_root();
    let handle = std::thread::Builder::new()
        .name("web-catalog".into())
        .spawn(move || {
            root.apply();
            run(job_rx, reply_tx)
        })
        .expect("spawning the web-catalog thread");
    Live {
        handle,
        jobs,
        replies,
    }
}

fn run(jobs: Receiver<Job>, replies: Sender<Reply>) {
    while let Ok(Job { request, cancel }) = jobs.recv() {
        match request {
            Request::Shutdown => break,
            #[cfg(test)]
            Request::PanicOutsideGuard => panic!("test: the worker thread dies"),
            Request::FetchImage {
                catalog_id,
                url,
                expected_sha256,
            } => {
                let ctx = ToolCtx::new(cancel);
                let result = catch_unwind(AssertUnwindSafe(|| {
                    let dir = images::cache_dir().ok_or("there is no cache folder")?;
                    images::fetch(&ctx, &dir, &url, expected_sha256.as_deref())
                }));
                let _ = replies.send(match result {
                    Ok(Ok(image)) => Reply::Image {
                        catalog_id,
                        width: image.width,
                        height: image.height,
                        rgba: image.rgba,
                    },
                    Ok(Err(reason)) => Reply::ImageFailed { catalog_id, reason },
                    Err(_) => Reply::ImageFailed {
                        catalog_id,
                        reason: "the picture loader crashed".into(),
                    },
                });
            }
            Request::GitHubRefresh {
                catalog_id,
                owner,
                repo,
            } => {
                let ctx = ToolCtx::new(cancel);
                let result = catch_unwind(AssertUnwindSafe(|| {
                    let work = images::cache_dir()
                        .and_then(|d| d.parent().map(|p| p.join("github")))
                        .ok_or("there is no cache folder")?;
                    let today = crate::take_writer::format_date(unix_now());
                    github::fetch_snapshot(&ctx, &work, &owner, &repo, &today)
                }));
                let _ = replies.send(match result {
                    Ok(Ok(snapshot)) => Reply::GitHub {
                        catalog_id,
                        snapshot,
                    },
                    Ok(Err(reason)) => Reply::GitHubFailed { catalog_id, reason },
                    Err(_) => Reply::GitHubFailed {
                        catalog_id,
                        reason: "the GitHub lookup crashed".into(),
                    },
                });
            }
            Request::CatalogRefresh {
                source,
                current_generated_at,
            } => {
                let ctx = ToolCtx {
                    path: source.tool_path.clone(),
                    cancel,
                };
                let result = catch_unwind(AssertUnwindSafe(|| {
                    refresh::fetch_and_check(
                        &ctx,
                        &source,
                        &current_generated_at,
                        env!("CARGO_PKG_VERSION"),
                    )
                }));
                let outcome = result
                    .unwrap_or_else(|_| Outcome::Unreachable("the catalogue check crashed".into()));
                let _ = replies.send(Reply::CatalogRefresh(outcome));
            }
            Request::Install(plan) => {
                let plan = *plan;
                let id = plan.entry.catalog_id.clone();
                let progress = |step| {
                    let _ = replies.send(Reply::Progress {
                        catalog_id: id.clone(),
                        step,
                    });
                };
                let result = catch_unwind(AssertUnwindSafe(|| {
                    install::install(&plan, &cancel, &progress)
                }));
                let reply = match result {
                    Ok(Ok(record)) => Reply::Installed(record),
                    Ok(Err(error)) => Reply::InstallFailed {
                        catalog_id: id.clone(),
                        error,
                    },
                    Err(_) => Reply::InstallFailed {
                        catalog_id: id.clone(),
                        error: InstallError::Failed("the installer crashed".into()),
                    },
                };
                let _ = replies.send(reply);
            }
            Request::Uninstall {
                record,
                paths_in_use,
                data_roots,
            } => {
                let result = catch_unwind(AssertUnwindSafe(|| {
                    install::uninstall(
                        &record,
                        &paths_in_use,
                        |format, path| format.is_loaded(path),
                        &data_roots,
                    )
                }));
                let catalog_id = record.catalog_id;
                let _ = replies.send(match result {
                    Ok(Ok(outcome)) => Reply::Uninstalled {
                        catalog_id,
                        outcome,
                    },
                    Ok(Err(reason)) => Reply::UninstallFailed { catalog_id, reason },
                    Err(_) => Reply::UninstallFailed {
                        catalog_id,
                        reason: "the uninstaller crashed".into(),
                    },
                });
            }
        }
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
