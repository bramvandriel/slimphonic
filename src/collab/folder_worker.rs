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
use std::time::SystemTime;

/// One request: `id` rises with every one, so the GUI can tell which began before a write.
pub(crate) struct Ask {
    pub(crate) id: u64,
    pub(crate) dir: PathBuf,
    /// My session's id: my own people file is left out.
    pub(crate) nonce: u64,
    /// The last answer was dropped: report every piece again.
    pub(crate) fresh: bool,
}

pub(crate) struct FolderNews {
    /// The `Ask::id` it answers.
    pub(crate) began: u64,
    pub(crate) people: Vec<Other>,
    /// The live sessions of this computer that have the song open.
    pub(crate) live: Vec<u64>,
    pub(crate) locks: BTreeMap<u64, LockFile>,
    pub(crate) lock_warnings: LoadWarnings,
    /// The pieces whose files moved since the last answer, and those still arriving.
    pub(crate) pieces: Vec<(PieceName, PieceOnDisk)>,
}

/// What the last answer saw of the piece files; a piece is read again only when its stamp moved.
#[derive(Default)]
pub(crate) struct Sweep {
    dir: Option<PathBuf>,
    stamps: HashMap<PieceName, (u64, Option<SystemTime>)>,
    arriving: HashSet<PieceName>,
    warned_people: BTreeSet<String>,
    warned_locks: BTreeSet<String>,
}

impl Sweep {
    pub(crate) fn answer(&mut self, ask: &Ask) -> FolderNews {
        if ask.fresh || self.dir.as_ref() != Some(&ask.dir) {
            *self = Sweep {
                dir: Some(ask.dir.clone()),
                ..Default::default()
            };
        }
        let dir = &ask.dir;
        // Warnings of the people files and the sweep were never shown by the polls.
        let mut ignored = LoadWarnings::default();
        let people = presence::others(dir, ask.nonce, &mut self.warned_people, &mut ignored);
        let live = crate::settings::sessions_dir()
            .map(|sessions| session_marker::live_nonces_with_open(&sessions, dir))
            .unwrap_or_default();
        let mut lock_warnings = LoadWarnings::default();
        let locks = locks::read(dir, &mut self.warned_locks, &mut lock_warnings);
        let mut pieces = Vec::new();
        for name in piece_names(dir, &mut ignored) {
            let meta = std::fs::metadata(dir.join(name.file())).ok();
            let stamp = meta.map(|m| (m.len(), m.modified().ok()));
            let moved = stamp.is_some() && self.stamps.get(&name) != stamp.as_ref();
            if !moved && !self.arriving.contains(&name) {
                continue;
            }
            // The stamp is taken before the read: a change during it is read next time.
            self.stamps.extend(stamp.map(|s| (name, s)));
            let read = read_one(dir, name, &mut ignored);
            match read {
                PieceOnDisk::Arriving { .. } => self.arriving.insert(name),
                _ => self.arriving.remove(&name),
            };
            pieces.push((name, read));
        }
        FolderNews {
            began: ask.id,
            people,
            live,
            locks,
            lock_warnings,
            pieces,
        }
    }
}

/// The GUI thread's side: the worker, the one request in flight and the pieces of the last answer.
#[derive(Default)]
pub(crate) struct FolderWatch {
    worker: Option<WorkerThread<Ask, FolderNews>>,
    sent: u64,
    /// An answer to a request up to this id began before my last read or write of `locks/` or my
    /// last save or open, and is dropped whole.
    fence: u64,
    pub(crate) waiting: bool,
    fresh: bool,
    /// The pieces the last answer carried that the session does not know yet: what is under way
    /// or arrived. Replaced by every answer.
    pub(crate) pieces: Vec<(PieceName, PieceOnDisk)>,
}

impl FolderWatch {
    /// Asks for a look at `dir`, unless one is under way.
    pub(crate) fn ask(&mut self, dir: &Path, nonce: u64) {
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
        self.sent += 1;
        let (id, fresh) = (self.sent, std::mem::take(&mut self.fresh));
        let dir = dir.to_path_buf();
        self.waiting = worker.send(Ask {
            id,
            dir,
            nonce,
            fresh,
        });
    }

    /// Every request sent so far would read the folder as it stood before this moment.
    pub(crate) fn fence(&mut self) {
        self.fence = self.sent;
    }

    /// The newest answer that is not older than the fence; a stale one is dropped and the next
    /// request reports every piece again.
    pub(crate) fn take(&mut self) -> Option<FolderNews> {
        let worker = self.worker.as_ref()?;
        let news = worker.replies().pop();
        // A worker that died (a panic) answers nothing more: the next ask starts a new one.
        if news.is_some() || worker.is_dead() {
            self.waiting = false;
        }
        let news = news?;
        if news.began <= self.fence {
            self.fresh = true;
            return None;
        }
        Some(news)
    }
}
