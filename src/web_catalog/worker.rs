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

/// How long `Drop` waits for a cancelled job to wind down before it lets the thread go.
const DROP_JOIN_LIMIT: Duration = Duration::from_millis(1500);

pub(crate) const STOPPED_UNEXPECTEDLY: &str = "the installer stopped unexpectedly";

#[derive(Debug)]
pub(crate) enum Request {
    Install(Box<PlannedInstall>),
    Uninstall {
        record: Record,
        paths_in_use: Vec<PathBuf>,
    },
    Shutdown,
    /// Kills the thread (a panic outside the per-job guard) to test the respawn.
    #[cfg(test)]
    PanicOutsideGuard,
}

impl Request {
    /// The catalogue entry a job is about; `None` for a request that is no job.
    fn catalog_id(&self) -> Option<&str> {
        match self {
            Request::Install(plan) => Some(&plan.entry.catalog_id),
            Request::Uninstall { record, .. } => Some(&record.catalog_id),
            Request::Shutdown => None,
            #[cfg(test)]
            Request::PanicOutsideGuard => Some("panic-outside-guard"),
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
    /// The thread ended without being asked to; the jobs it held follow as failures.
    Died,
}

impl Reply {
    /// The entry whose job this reply ends.
    fn terminal_id(&self) -> Option<&str> {
        match self {
            Reply::Installed(record) => Some(&record.catalog_id),
            Reply::InstallFailed { catalog_id, .. }
            | Reply::Uninstalled { catalog_id, .. }
            | Reply::UninstallFailed { catalog_id, .. } => Some(catalog_id),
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
    catalog_id: String,
    uninstall: bool,
}

pub(crate) struct WebCatalogWorker {
    live: Option<Live>,
    cancels: HashMap<String, Arc<AtomicBool>>,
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

    /// Whether a thread exists (it starts with the first request).
    pub(crate) fn is_running(&self) -> bool {
        self.live.is_some()
    }

    pub(crate) fn send(&mut self, request: Request) {
        self.reap_if_dead();
        let cancel = Arc::new(AtomicBool::new(false));
        if let Some(id) = request.catalog_id() {
            self.cancels.insert(id.to_string(), cancel.clone());
            self.pending.push(Pending {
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
        if let Some(flag) = self.cancels.get(catalog_id) {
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
            self.cancels.remove(&job.catalog_id);
            let catalog_id = job.catalog_id;
            self.backlog.push(if job.uninstall {
                Reply::UninstallFailed {
                    catalog_id,
                    reason: STOPPED_UNEXPECTEDLY.into(),
                }
            } else {
                Reply::InstallFailed {
                    catalog_id,
                    error: InstallError::Failed(STOPPED_UNEXPECTEDLY.into()),
                }
            });
        }
    }

    fn note(
        pending: &mut Vec<Pending>,
        cancels: &mut HashMap<String, Arc<AtomicBool>>,
        reply: &Reply,
    ) {
        if let Some(id) = reply.terminal_id() {
            if let Some(at) = pending.iter().position(|p| p.catalog_id == id) {
                pending.remove(at);
            }
            if !pending.iter().any(|p| p.catalog_id == id) {
                cancels.remove(id);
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
    let handle = std::thread::Builder::new()
        .name("web-catalog".into())
        .spawn(move || run(job_rx, reply_tx))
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
            } => {
                let result = catch_unwind(AssertUnwindSafe(|| {
                    install::uninstall(&record, &paths_in_use, |format, path| {
                        format.is_loaded(path)
                    })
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
