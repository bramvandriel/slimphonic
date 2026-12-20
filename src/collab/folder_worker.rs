//! The one thread that reads the song folder for the window that writes it: `people/`, `locks/`
//! and the piece files, one request at a time (a folder on a slow or vanished drive stalls this
//! thread and nothing else). The GUI thread asks, takes the answer once a frame and feeds it to
//! the code that used to read the folder itself (`app_presence.rs`, `app_locks.rs`). The direct
//! reads where a decision is taken (an open, a save, a take, a take-over) stay on the GUI thread.

use crate::app_state::session_marker;
use crate::collab::locks::{self, LockFile};
use crate::load_safety::LoadWarnings;
use crate::one_shot::WorkerThread;
use crate::project::pieces::{piece_names, read_one, PieceName, PieceOnDisk};
use crate::project::presence::{self, Other};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// A file younger than this may be rewritten within the file system's time step with the same
/// size: it is read again at the next sweep.
const YOUNG: Duration = Duration::from_secs(2);

pub(crate) struct Ask {
    pub(crate) dir: PathBuf,
    /// My session's id: my own people file is left out.
    pub(crate) nonce: u64,
}

pub(crate) struct FolderNews {
    pub(crate) people: Vec<Other>,
    /// The live sessions of this computer that have the song open.
    pub(crate) live: Vec<u64>,
    pub(crate) locks: BTreeMap<u64, LockFile>,
    /// The pieces whose files moved since the last answer, and those still unsettled.
    pub(crate) pieces: Vec<(PieceName, PieceOnDisk)>,
}

/// The people files but mine, and the live sessions of this computer: the one read of both.
pub(crate) fn read_people(
    dir: &Path,
    nonce: u64,
    warned: &mut BTreeSet<String>,
    warnings: &mut LoadWarnings,
) -> (Vec<Other>, Vec<u64>) {
    let others = presence::others(dir, nonce, warned, warnings);
    let live = crate::settings::sessions_dir()
        .map(|sessions| session_marker::live_nonces_with_open(&sessions, dir))
        .unwrap_or_default();
    (others, live)
}

/// What the last answer saw of the piece files; a piece is read again only when its stamp moved.
#[derive(Default)]
pub(crate) struct Sweep {
    stamps: HashMap<PieceName, (u64, Option<SystemTime>)>,
    /// Pieces to read again whatever their stamp: arriving, failed or just written.
    unsettled: HashSet<PieceName>,
    warned_people: BTreeSet<String>,
}

impl Sweep {
    pub(crate) fn answer(&mut self, ask: &Ask) -> FolderNews {
        let dir = &ask.dir;
        // The warnings of the polls were never shown; the direct reads say them.
        let mut ignored = LoadWarnings::default();
        let (people, live) = read_people(dir, ask.nonce, &mut self.warned_people, &mut ignored);
        let locks = locks::read(dir, &mut BTreeSet::new(), &mut ignored);
        let mut pieces = Vec::new();
        for name in piece_names(dir, &mut ignored) {
            let meta = std::fs::metadata(dir.join(name.file())).ok();
            let time = meta.as_ref().and_then(|m| m.modified().ok());
            let stamp = meta.map(|m| (m.len(), time));
            let moved = stamp.is_some() && self.stamps.get(&name) != stamp.as_ref();
            if !moved && !self.unsettled.contains(&name) {
                continue;
            }
            // The stamp is taken before the read: a change during it is read next time.
            self.stamps.extend(stamp.map(|s| (name, s)));
            let read = read_one(dir, name, &mut ignored);
            let young = time.is_some_and(|t| t.elapsed().is_ok_and(|age| age < YOUNG));
            let whole = matches!(&read, PieceOnDisk::Read { have, of, .. } if have == of);
            if whole && !young {
                self.unsettled.remove(&name);
            } else {
                self.unsettled.insert(name);
            }
            pieces.push((name, read));
        }
        FolderNews {
            people,
            live,
            locks,
            pieces,
        }
    }
}

/// The GUI thread's side: the worker, the one request in flight and the pieces not yet known.
#[derive(Default)]
pub(crate) struct FolderWatch {
    worker: Option<WorkerThread<Ask, FolderNews>>,
    pub(crate) waiting: bool,
    /// `ui_time` the request in flight, or the last answer, was sent at: what an answer's age
    /// counts from.
    pub(crate) asked_at: f64,
    /// `ui_time` of the next request. A hanging folder, or a worker that cannot start, is
    /// asked again at this pace and no faster.
    pub(crate) due_at: f64,
    /// The pieces the answers carried whose bytes the session does not know yet (what is under
    /// way or arrived), by name; a newer answer about a piece replaces it.
    pub(crate) pieces: HashMap<PieceName, PieceOnDisk>,
}

impl FolderWatch {
    /// Asks for a look at `dir`, unless one is under way.
    pub(crate) fn ask(&mut self, dir: &Path, nonce: u64, now: f64) {
        self.due_at = now + presence::POLL_SECS;
        if self.worker.as_ref().is_some_and(WorkerThread::is_dead) {
            (self.worker, self.waiting) = (None, false);
        }
        if self.waiting {
            return;
        }
        let worker = self.worker.get_or_insert_with(|| {
            WorkerThread::spawn("folder_worker", |asks, news| {
                let mut sweep = Sweep::default();
                while let Ok(ask) = asks.recv() {
                    if news.send(sweep.answer(&ask)).is_err() {
                        break;
                    }
                }
            })
        });
        let dir = dir.to_path_buf();
        self.asked_at = now;
        self.waiting = worker.send(Ask { dir, nonce });
    }

    /// I read or wrote what a request in flight reads: its answer would be older than that. The
    /// worker is let go (it ends after its read) and the next ask starts one that reports every
    /// piece again.
    pub(crate) fn fence(&mut self) {
        if self.waiting {
            (self.worker, self.waiting) = (None, false);
        }
    }

    /// The newest answer, if there is one.
    pub(crate) fn take(&mut self) -> Option<FolderNews> {
        let worker = self.worker.as_ref()?;
        let news = worker.replies().pop();
        // A worker that died (a panic) answers nothing more: the next ask starts a new one.
        if news.is_some() || worker.is_dead() {
            self.waiting = false;
        }
        news
    }
}
