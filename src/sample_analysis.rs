//! The notes and chords of the song's sample files, found off the GUI thread: one table keyed by
//! the file's path, filled one file at a time by its own worker. The app states the whole set of
//! files it wants once a frame (`want`), so nothing here follows loads, undo or renames. The
//! table is outside the undo state and not saved.

use crate::one_shot::{catch_job, WorkerThread, WORKER_DIED};
use pitch_detect::Area;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[cfg(test)]
mod tests;

/// What the table can say about a file.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Analysis {
    Waiting,
    Areas(Arc<[Area]>),
    /// Not a wanted file, or one that could not be analysed.
    Unknown,
}

#[derive(Clone)]
struct Request {
    path: PathBuf,
    stop: Arc<AtomicBool>,
}

type Reply = Result<Arc<[Area]>, String>;

#[derive(Default)]
pub(crate) struct SampleAnalyses {
    /// Every wanted file; a failed one stays, as `Unknown`, so it is not asked again.
    files: HashMap<PathBuf, Analysis>,
    /// The one job in flight, a stopped one included until its reply is in.
    running: Option<Request>,
    worker: Option<WorkerThread<Request, Reply>>,
}

impl SampleAnalyses {
    /// States every file still wanted: the others are dropped, a job running for one of them
    /// stops, and the next waiting file is started, `first` before the rest.
    pub(crate) fn want(&mut self, files: &HashSet<&Path>, first: Option<&Path>) {
        self.files.retain(|path, _| files.contains(path.as_path()));
        for path in files {
            if !self.files.contains_key(*path) {
                self.files.insert(path.to_path_buf(), Analysis::Waiting);
            }
        }
        if let Some(job) = &self.running {
            if !files.contains(job.path.as_path()) {
                self.stop_running();
            }
            return;
        }
        let mut in_order = first.into_iter().chain(files.iter().copied());
        let Some(next) = in_order.find(|path| self.files.get(*path) == Some(&Analysis::Waiting))
        else {
            return;
        };
        let job = Request {
            path: next.to_path_buf(),
            stop: Arc::default(),
        };
        self.running = Some(job.clone());
        // A dead worker takes no request: `poll` finds it and answers for it.
        self.worker.get_or_insert_with(spawn_worker).send(job);
    }

    /// Stops the running job; its file, while wanted, waits for the next one.
    pub(crate) fn stop_running(&self) {
        if let Some(job) = &self.running {
            job.stop.store(true, Ordering::Relaxed);
        }
    }

    /// Takes in the running job's reply; the worker has woken the GUI for it.
    pub(crate) fn poll(&mut self) {
        let Some(worker) = &self.worker else { return };
        let dead = worker.is_dead();
        let result = match worker.replies().pop() {
            Some(result) => result,
            None if dead => Err(WORKER_DIED.to_string()),
            None => return,
        };
        if dead {
            self.worker = None;
        }
        let Some(Request { path, stop }) = self.running.take() else {
            return;
        };
        // Stopped: a file that is still wanted, or again, waits and gets a new job.
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let analysis = result.map_or_else(
            |e| {
                eprintln!("sample analysis: {}: {e}", path.display());
                Analysis::Unknown
            },
            Analysis::Areas,
        );
        self.files.insert(path, analysis);
    }

    #[cfg_attr(not(test), allow(dead_code))] // read by the strips that draw the names
    pub(crate) fn of(&self, path: &Path) -> Analysis {
        self.files.get(path).cloned().unwrap_or(Analysis::Unknown)
    }
}

fn spawn_worker() -> WorkerThread<Request, Reply> {
    WorkerThread::spawn("sample-analysis", |requests, replies| {
        while let Ok(Request { path, stop }) = requests.recv() {
            if replies
                .send(catch_job(|| analyse_file(&path, &stop)))
                .is_err()
            {
                return;
            }
            crate::gui_wake::wake();
        }
    })
}

/// The whole file's areas; `DECODE_CANCELLED` soon after `stop` is set.
fn analyse_file(path: &Path, stop: &AtomicBool) -> Reply {
    let audio = audio_decode::decode_audio_file_cancellable(path, Some(stop))?;
    let mono = onsets::mono_of(&audio.samples, audio.channels.into());
    let rate = audio.sample_rate;
    // A long file's stereo copy is not held through the analysis.
    drop(audio);
    pitch_detect::analyse(&mono, rate, &|| !stop.load(Ordering::Relaxed))
        .map(Arc::from)
        .ok_or_else(|| audio_decode::DECODE_CANCELLED.to_string())
}
