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
    running: Option<(PathBuf, Arc<AtomicBool>)>,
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
        if let Some((path, stop)) = &self.running {
            if !files.contains(path.as_path()) {
                stop.store(true, Ordering::Relaxed);
            }
            return;
        }
        let mut in_order = first.into_iter().chain(files.iter().copied());
        let Some(next) = in_order.find(|path| self.files.get(*path) == Some(&Analysis::Waiting))
        else {
            return;
        };
        let stop = Arc::new(AtomicBool::new(false));
        self.running = Some((next.to_path_buf(), stop.clone()));
        // A dead worker takes no request: `poll` finds it and answers for it.
        self.worker.get_or_insert_with(spawn_worker).send(Request {
            path: next.to_path_buf(),
            stop,
        });
    }

    /// Takes in the running job's reply. `true` when a file's analysis landed or failed; the
    /// worker has woken the GUI for it.
    pub(crate) fn poll(&mut self) -> bool {
        let (Some(worker), Some(_)) = (&self.worker, &self.running) else {
            return false;
        };
        let dead = worker.is_dead();
        let result = match worker.replies().pop() {
            Some(result) => result,
            None if dead => Err(WORKER_DIED.to_string()),
            None => return false,
        };
        if dead {
            self.worker = None;
        }
        let Some((path, stop)) = self.running.take() else {
            return false;
        };
        // Stopped: if the file is wanted again by now, it still waits and gets a new job.
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        let analysis = result.map_or_else(
            |e| {
                eprintln!("sample analysis: {}: {e}", path.display());
                Analysis::Unknown
            },
            Analysis::Areas,
        );
        self.files.insert(path, analysis);
        true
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
    pitch_detect::analyse_while(&mono, rate, &|| !stop.load(Ordering::Relaxed))
        .map(Arc::from)
        .ok_or_else(|| audio_decode::DECODE_CANCELLED.to_string())
}
