//! The session marker: a small file per running Slimphonic naming the project it has open, so
//! the next start can tell a crash from a clean exit and reopen the project. Written by
//! `app_session_marker.rs`; the files sit in `settings::sessions_dir()`.

use crate::platform;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Where a session is in reopening its project: a crash while `Reopening` makes the next
/// start blank instead of looping on a project that kills the app. `Waiting` is a crashed
/// session's marker that lists takes and was not reopened: it only waits for its song to be
/// opened, and expires after 30 days.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Stage {
    Open,
    Reopening,
    Waiting,
}

/// A take a session was recording, for the next start to rescue: the file and what placing its
/// clip needs (the inputs of `place_take_clip`; the length comes from the file itself).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct TakeEntry {
    /// The take's file in this machine's folder: it stays there until a Save copies it in.
    pub(crate) path: PathBuf,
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
    /// Which app in the process wrote it: two windows of one process share the pid.
    #[serde(default)]
    pub(crate) nonce: u64,
    pub(crate) process_start: u64,
    pub(crate) boot_id: String,
    pub(crate) stage: Stage,
    pub(crate) takes: Vec<TakeEntry>,
}

impl SessionMarker {
    /// This process's marker for `project_dir`.
    pub(crate) fn own(project_dir: PathBuf, stage: Stage, nonce: u64) -> Self {
        Self {
            project_dir,
            package: None,
            pid: std::process::id(),
            nonce,
            process_start: platform::process::own_start_time(),
            boot_id: platform::os::boot_id(),
            stage,
            takes: Vec::new(),
        }
    }

    /// Whether this session had the song `dir` (or its `package`) open.
    pub(crate) fn names(&self, dir: &Path, package: Option<&Path>) -> bool {
        self.project_dir == dir || (package.is_some() && self.package.as_deref() == package)
    }

    /// Only a running process with this pid, start time and boot is the one that wrote it.
    pub(crate) fn is_live(&self) -> bool {
        self.boot_id == platform::os::boot_id()
            && platform::process::is_alive_since(self.pid, self.process_start)
    }

    pub(crate) fn path_in(&self, sessions: &Path) -> PathBuf {
        file_for(sessions, self.nonce)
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

/// Named by the window's nonce, not the pid: pids restart low after a reboot, and a new
/// session must not overwrite a crashed one's marker (the takes it lists wait there).
pub(crate) fn file_for(sessions: &Path, nonce: u64) -> PathBuf {
    sessions.join(format!("{nonce:016x}.json"))
}

/// This process's window nonce, made once so the crash and exit hooks know the marker file
/// before the app exists. Tests that reopen a song in a second app of the process mean the same
/// window; the ones that mean another set their own `nonce`.
pub(crate) fn own_nonce() -> u64 {
    static NONCE: std::sync::LazyLock<u64> = std::sync::LazyLock::new(|| {
        if cfg!(test) {
            0
        } else {
            crate::app_state::random_id()
        }
    });
    *NONCE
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

/// The nonces of the live sessions that have `dir` open.
pub(crate) fn live_nonces_with_open(sessions: &Path, dir: &Path) -> Vec<u64> {
    read_all(sessions)
        .into_iter()
        .filter(|(_, _, m)| m.project_dir == dir && m.is_live())
        .map(|(_, _, m)| m.nonce)
        .collect()
}

/// The song folders live sessions have open.
pub(crate) fn live_open_dirs(sessions: &Path) -> Vec<PathBuf> {
    read_all(sessions)
        .into_iter()
        .filter(|(_, _, m)| m.is_live())
        .map(|(_, _, m)| m.project_dir)
        .collect()
}

/// What this session's marker says now, and the reopening bookkeeping `update` finishes.
pub(crate) struct SessionMarkerState {
    /// This app's own, made once: what "is that marker mine" compares.
    pub(crate) nonce: u64,
    /// The project folder the marker file on disk names; `None` when there is no file.
    pub(crate) written_for: Option<PathBuf>,
    /// The crashed sessions' marker files whose takes this open recovered, kept (an automatic
    /// reopen's stays `Reopening`) until the first frame of the opened song completes.
    pub(crate) stale: Vec<PathBuf>,
    /// "recovered 14:03" and the `ui_time` it is shown until (or the first Manual save).
    pub(crate) title_suffix: Option<(String, f64)>,
    /// The takes the marker lists: the ones still recording, and the finished ones until the
    /// next write of the project, which holds their clips.
    pub(crate) takes: Vec<TakeEntry>,
    /// The takes the marker file on disk lists.
    pub(crate) written_takes: Vec<TakeEntry>,
}

impl Default for SessionMarkerState {
    fn default() -> Self {
        Self {
            nonce: own_nonce(),
            written_for: None,
            stale: Vec::new(),
            title_suffix: None,
            takes: Vec::new(),
            written_takes: Vec::new(),
        }
    }
}
