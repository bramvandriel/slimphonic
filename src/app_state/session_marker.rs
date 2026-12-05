//! The session marker: a small file per running Slimphonic naming the project it has open, so
//! the next start can tell a crash from a clean exit and reopen the project. Written by
//! `app_session_marker.rs`; the files sit in `settings::sessions_dir()`.

use crate::platform;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Where a session is in reopening its project: a crash while `Reopening` makes the next
/// start blank instead of looping on a project that kills the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Stage {
    Open,
    Reopening,
}

/// A take a session was recording, for the next start to rescue: the file and what placing its
/// clip needs (the inputs of `place_take_clip`; the length comes from the file itself).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct TakeEntry {
    /// The take's file in this machine's folder, while it records.
    pub(crate) path: PathBuf,
    /// Where it goes in the song's `samples/`, written before the move so a crash finds the
    /// take in exactly one of these two places.
    pub(crate) final_path: Option<PathBuf>,
    /// The placement the take made, once it exists: recovery places a take only when the
    /// reopened project holds no such placement on the track.
    pub(crate) instance_id: Option<u64>,
    pub(crate) track_id: u64,
    pub(crate) start_beat: f32,
    pub(crate) sample_rate: u32,
    /// Leading frames the clip skips (a rope's latency).
    pub(crate) trim_frames: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct SessionMarker {
    /// The folder the session works in: a package's working folder.
    pub(crate) project_dir: PathBuf,
    /// The package file `project_dir` is the working folder of, for the Status lines and, once
    /// a package can be opened, for a recovery to land on it.
    pub(crate) package: Option<PathBuf>,
    pub(crate) pid: u32,
    pub(crate) process_start: u64,
    pub(crate) boot_id: String,
    pub(crate) stage: Stage,
    pub(crate) takes: Vec<TakeEntry>,
}

impl SessionMarker {
    /// This process's marker for `project_dir`.
    pub(crate) fn own(project_dir: PathBuf, stage: Stage) -> Self {
        Self {
            project_dir,
            package: None,
            pid: std::process::id(),
            process_start: platform::process::own_start_time(),
            boot_id: platform::os::boot_id(),
            stage,
            takes: Vec::new(),
        }
    }

    /// Only a running process with this pid, start time and boot is the one that wrote it.
    pub(crate) fn is_live(&self) -> bool {
        self.boot_id == platform::os::boot_id()
            && platform::process::is_alive_since(self.pid, self.process_start)
    }

    pub(crate) fn path_in(&self, sessions: &Path) -> PathBuf {
        file_for(sessions, self.pid)
    }

    pub(crate) fn write(&self, sessions: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(sessions)?;
        let json = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        platform::fs::write_atomic(
            &self.path_in(sessions),
            &json,
            platform::fs::Durability::Synced,
        )
    }
}

pub(crate) fn file_for(sessions: &Path, pid: u32) -> PathBuf {
    sessions.join(format!("{pid}.json"))
}

/// Every readable marker in `sessions` with its file path and write time. An unreadable file
/// is deleted: it names no project and would be found again at every start.
pub(crate) fn read_all(sessions: &Path) -> Vec<(PathBuf, std::time::SystemTime, SessionMarker)> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(sessions).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let parsed = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<SessionMarker>(&bytes).ok());
        match parsed {
            Some(marker) => {
                let written = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(std::time::UNIX_EPOCH);
                found.push((path, written, marker));
            }
            None => {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
    found
}

/// The pids of the live sessions that have `dir` open.
pub(crate) fn live_pids_with_open(sessions: &Path, dir: &Path) -> Vec<u32> {
    read_all(sessions)
        .into_iter()
        .filter(|(_, _, m)| m.project_dir == dir && m.is_live())
        .map(|(_, _, m)| m.pid)
        .collect()
}

/// What this session's marker says now, and the reopening bookkeeping `update` finishes.
#[derive(Default)]
pub(crate) struct SessionMarkerState {
    /// The project folder the marker file on disk names; `None` when there is no file.
    pub(crate) written_for: Option<PathBuf>,
    /// The crashed session's marker file, kept (stage `Reopening`) until the first frame of
    /// the reopened project completes.
    pub(crate) reopening_from: Option<PathBuf>,
    /// "recovered 14:03" and the `ui_time` it is shown until (or the first Manual save).
    pub(crate) title_suffix: Option<(String, f64)>,
    /// The takes the marker lists; `placed` once the model holds their clip, after which the
    /// next write of the project drops them.
    pub(crate) takes: Vec<TrackedTake>,
    /// The takes the marker file on disk lists.
    pub(crate) written_takes: Vec<TakeEntry>,
}

#[derive(Clone)]
pub(crate) struct TrackedTake {
    pub(crate) entry: TakeEntry,
    pub(crate) placed: bool,
}

impl SessionMarkerState {
    /// The project on disk now holds every placed take's clip: they leave the marker.
    pub(crate) fn drop_placed_takes(&mut self) {
        self.takes.retain(|t| !t.placed);
    }
}
