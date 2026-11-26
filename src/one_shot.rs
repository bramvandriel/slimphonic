//! Off-GUI work that survives a panic: `OneShot`, a job that runs once on its
//! own thread while the GUI polls for its result (a panic or a dead thread
//! reads as `Lost`, never as still pending), and `WorkerThread`, the spawn,
//! check and send shell of a long-lived decode worker that its owner respawns
//! when the thread is gone.

use crate::lock::LockIgnorePoison;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::Mutex;
use std::thread::JoinHandle;

/// What a poll found.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum JobPoll<T> {
    Pending,
    Done(T),
    /// The job panicked or its thread is gone without an answer.
    Lost,
}

/// The receiver sits in a mutex so a job can live in egui's shared memory (`Sync`).
pub(crate) struct OneShot<T> {
    rx: Mutex<Receiver<T>>,
}

impl<T: Send + 'static> OneShot<T> {
    /// Runs `job` on a thread called `name`; with a `wake` context the GUI is
    /// asked to repaint once the job ends, answered or not. A failed spawn is
    /// the caller's to report.
    pub(crate) fn spawn(
        name: &str,
        wake: Option<eframe::egui::Context>,
        job: impl FnOnce() -> T + Send + 'static,
    ) -> Result<Self, String> {
        let (tx, rx) = mpsc::channel();
        let root = crate::settings::inherit_test_root();
        std::thread::Builder::new()
            .name(name.to_string())
            .spawn(move || {
                root.apply();
                if let Ok(value) = catch_unwind(AssertUnwindSafe(job)) {
                    let _ = tx.send(value);
                }
                // Closed before the wake, so the repaint's poll sees `Lost`, not `Pending`.
                drop(tx);
                if let Some(ctx) = wake {
                    ctx.request_repaint();
                }
            })
            .map_err(|e| format!("could not start the {name} thread: {e}"))?;
        Ok(Self { rx: Mutex::new(rx) })
    }

    pub(crate) fn poll(&self) -> JobPoll<T> {
        match self.rx.lock_ignore_poison().try_recv() {
            Ok(value) => JobPoll::Done(value),
            Err(TryRecvError::Empty) => JobPoll::Pending,
            Err(TryRecvError::Disconnected) => JobPoll::Lost,
        }
    }
}

/// The answer to a request whose job panicked.
pub(crate) const JOB_PANICKED: &str = "the decoder stopped unexpectedly on this file";
/// The answer to a request the worker thread died holding.
pub(crate) const WORKER_DIED: &str = "the decode worker stopped unexpectedly";

/// Runs one worker request: a panic is that request's error, and the worker
/// goes on to the next.
pub(crate) fn catch_job<T>(job: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(job)).unwrap_or_else(|_| Err(JOB_PANICKED.to_string()))
}

/// A long-lived worker thread with its request and reply channels. Its owner
/// asks `is_dead` before each send and, when true, answers what the thread
/// held with an error, drops this and spawns a new one.
pub(crate) struct WorkerThread<Req, Rep> {
    tx: Sender<Req>,
    rx: Receiver<Rep>,
    /// `None` when the spawn failed: the worker then counts as dead.
    handle: Option<JoinHandle<()>>,
}

impl<Req: Send + 'static, Rep: Send + 'static> WorkerThread<Req, Rep> {
    /// `body` loops over the requests until the channel closes.
    pub(crate) fn spawn(
        name: &str,
        body: impl FnOnce(Receiver<Req>, Sender<Rep>) + Send + 'static,
    ) -> Self {
        let (tx, req_rx) = mpsc::channel();
        let (reply_tx, rx) = mpsc::channel();
        let root = crate::settings::inherit_test_root();
        let handle = std::thread::Builder::new()
            .name(name.to_string())
            .spawn(move || {
                root.apply();
                body(req_rx, reply_tx)
            })
            .inspect_err(|e| eprintln!("could not start the {name} thread: {e}"))
            .ok();
        Self { tx, rx, handle }
    }

    pub(crate) fn is_dead(&self) -> bool {
        self.handle.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// `false` when the thread is gone and the request was not taken.
    pub(crate) fn send(&self, request: Req) -> bool {
        self.tx.send(request).is_ok()
    }

    /// Every reply that has arrived, in order.
    pub(crate) fn replies(&self) -> Vec<Rep> {
        self.rx.try_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn settle<T: Send + 'static>(job: &OneShot<T>) -> JobPoll<T> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match job.poll() {
                JobPoll::Pending => {
                    assert!(Instant::now() < deadline, "the job never ended");
                    std::thread::sleep(Duration::from_millis(1));
                }
                other => return other,
            }
        }
    }

    #[test]
    fn a_finished_job_hands_over_its_value() {
        let job = OneShot::spawn("one_shot_test", None, || 7).unwrap();
        assert_eq!(settle(&job), JobPoll::Done(7));
    }

    #[test]
    fn a_panicking_job_reads_as_lost_and_never_as_pending() {
        let job = OneShot::<u8>::spawn("one_shot_test", None, || panic!("boom")).unwrap();
        assert_eq!(settle(&job), JobPoll::Lost);
        assert_eq!(job.poll(), JobPoll::Lost);
    }

    #[test]
    fn a_panicking_request_is_an_error_and_not_a_dead_worker() {
        let worker = WorkerThread::<bool, Result<u8, String>>::spawn("one_shot_test", |rx, tx| {
            while let Ok(panics) = rx.recv() {
                let _ = tx.send(catch_job(|| if panics { panic!("boom") } else { Ok(1) }));
            }
        });
        assert!(worker.send(true));
        assert!(worker.send(false));
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut replies = Vec::new();
        while replies.len() < 2 {
            assert!(Instant::now() < deadline, "the worker never answered");
            replies.extend(worker.replies());
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(replies, vec![Err(JOB_PANICKED.to_string()), Ok(1)]);
        assert!(!worker.is_dead());
    }

    #[test]
    fn a_worker_that_returned_is_dead_and_takes_no_request() {
        let worker = WorkerThread::<u8, u8>::spawn("one_shot_test", |_, _| {});
        let deadline = Instant::now() + Duration::from_secs(10);
        while !worker.is_dead() {
            assert!(Instant::now() < deadline, "the worker never ended");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(!worker.send(1));
    }

    #[test]
    fn a_job_that_finishes_wakes_the_gui_once() {
        let ctx = eframe::egui::Context::default();
        let before = ctx.cumulative_pass_nr();
        let job = OneShot::spawn("one_shot_test", Some(ctx.clone()), || ()).unwrap();
        assert_eq!(settle(&job), JobPoll::Done(()));
        // The wake follows the send on the same thread: give it a moment.
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ctx.has_requested_repaint() {
            assert!(Instant::now() < deadline, "no repaint was requested");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(ctx.cumulative_pass_nr(), before);
    }
}
