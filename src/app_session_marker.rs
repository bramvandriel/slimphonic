//! The session marker's owner: writes it when the project home changes, removes it on a clean
//! exit, reopens the project a crashed session had open (once: a crash while reopening makes
//! the next start blank) and refuses a folder another live Slimphonic has open.
//! The file and its liveness test are `app_state/session_marker.rs`.

use crate::app_state::{session_marker, SessionMarker, Severity, Stage, TakeEntry};
use crate::SlimphonicApp;
use std::path::{Path, PathBuf};

/// How long the "recovered" title suffix stays when nothing is saved.
const RECOVERED_SUFFIX_SECS: f64 = 300.0;

const CRASH_WAITS: &str =
    "Slimphonic stopped unexpectedly last time; start it without a file to recover that song";

/// Deletes this process's marker: the exit was clean. A free function so `main` can call it
/// once the window has closed.
pub(crate) fn remove_own_marker() {
    if let Some(sessions) = crate::settings::sessions_dir() {
        let _ = std::fs::remove_file(session_marker::file_for(
            &sessions,
            session_marker::own_nonce(),
        ));
    }
}

/// What a Status line says of the takes an open placed.
pub(crate) fn recovered_recordings(placed: &[String]) -> String {
    format!(
        "{} recording(s) that were not placed: {}",
        placed.len(),
        placed.join(", ")
    )
}

/// The name a Status line gives a project folder: a hidden one is "Unsaved <date time>".
pub(crate) fn project_label(dir: &Path) -> String {
    let name = crate::project::pieces::shown_folder_name(dir);
    if crate::settings::is_unsaved_dir(dir) {
        crate::settings::unsaved_label(&name)
    } else {
        name
    }
}

/// A crashed session's marker the start did not reopen: one that lists takes waits for its song
/// to be opened, one that lists none is of no use.
fn park(sessions: &Path, mut marker: SessionMarker) {
    if marker.takes.is_empty() {
        let _ = std::fs::remove_file(marker.path_in(sessions));
    } else if marker.stage != Stage::Waiting {
        marker.stage = Stage::Waiting;
        let _ = marker.write(sessions);
    }
}

/// "14:03" on the local clock.
fn clock_label(time: std::time::SystemTime) -> String {
    let t = crate::platform::stdout::local_time(time);
    format!("{:02}:{:02}", t.hour, t.minute)
}

impl SlimphonicApp {
    /// Brings the marker file in line with the project home: written once the folder exists
    /// (a hidden folder appears with its first write), gone while there is no project on disk.
    /// Held back while crashed sessions' markers are being recovered (`session_marker_frame` finishes).
    pub(crate) fn sync_session_marker(&mut self) {
        let Some(sessions) = crate::settings::sessions_dir() else {
            return;
        };
        if !self.save.marker.stale.is_empty() {
            return;
        }
        let home = self.save.home.dir().to_path_buf();
        if !home.is_dir() {
            self.remove_session_marker();
            return;
        }
        let takes = self.save.marker.takes.clone();
        if self.save.marker.written_for.as_ref() == Some(&home)
            && self.save.marker.written_takes == takes
        {
            return;
        }
        let mut marker = SessionMarker::own(home.clone(), Stage::Open, self.save.marker.nonce);
        marker.package = self.save.home.package().map(Path::to_path_buf);
        marker.takes = takes.clone();
        match marker.write(&sessions) {
            Ok(()) => {
                self.save.marker.written_for = Some(home);
                self.save.marker.written_takes = takes;
            }
            Err(e) => {
                eprintln!("Session marker not written: {e}");
                self.status.error(format!(
                    "Crash recovery is off: the session marker was not written ({e})"
                ));
            }
        }
    }

    /// A take's writer exists: the marker lists its file from now on.
    pub(crate) fn track_take_in_marker(&mut self, entry: TakeEntry) {
        self.save.marker.takes.push(entry);
        self.sync_session_marker();
    }

    /// A take that holds no audio is not worth recovering: its entry goes at once.
    pub(crate) fn drop_take_from_marker(&mut self, take: &Path) {
        self.save.marker.takes.retain(|t| t.path != take);
        self.sync_session_marker();
    }

    /// A split take's parts are on disk: one write lists them, in the order their clips are
    /// placed, where the original's entry was. The original file is no longer listed.
    pub(crate) fn replace_take_in_marker(&mut self, original: &Path, parts: Vec<TakeEntry>) {
        self.save.marker.takes.retain(|t| t.path != original);
        self.save.marker.takes.extend(parts);
        self.sync_session_marker();
    }

    /// A running take's start is resolved after it began: its entry follows, once per change.
    pub(crate) fn refresh_marker_takes(&mut self) {
        let mut changed = false;
        for entry in &mut self.save.marker.takes {
            let Some(take) = self.takes.active_takes.get(&entry.track_id) else {
                continue;
            };
            if take.writer.path() != entry.path {
                continue;
            }
            if entry.start_beat != take.start_beat || entry.trim_frames != take.trim_frames {
                entry.start_beat = take.start_beat;
                entry.trim_frames = take.trim_frames;
                changed = true;
            }
        }
        if changed {
            self.sync_session_marker();
        }
    }

    /// Opens recover the takes of every crashed session's marker that names this song, and
    /// those markers go at the first frame. Nothing is adopted from `takes/` by its own: a
    /// take no marker lists and no clip names is the 30-day cleanup's. Returns what it did, for
    /// the Status line.
    pub(crate) fn recover_waiting_takes(&mut self) -> Option<String> {
        // A read-only window leaves the crashed session's takes and marker for a writable open.
        if self.save.read_only.is_some() {
            return None;
        }
        let sessions = crate::settings::sessions_dir()?;
        let (dir, package) = (
            self.save.home.dir().to_path_buf(),
            self.save.home.package().map(Path::to_path_buf),
        );
        let mut entries = Vec::new();
        for (path, _, marker) in session_marker::read_all(&sessions) {
            // The crashed song opened by hand is recovered, takes or none: else the next plain
            // start would reopen it again. Safe mode only looks.
            if (!marker.takes.is_empty() || !self.save.safe_mode)
                && !marker.is_live()
                && marker.names(&dir, package.as_deref())
            {
                entries.extend(marker.takes);
                if !self.save.marker.stale.contains(&path) {
                    self.save.marker.stale.push(path);
                }
            }
        }
        let (placed, left) = self.recover_takes(entries);
        let note = [
            (!placed.is_empty()).then(|| format!("recovered {}", recovered_recordings(&placed))),
            (!left.is_empty()).then(|| format!("left alone: {}", left.join(", "))),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("; ");
        (!note.is_empty()).then_some(note)
    }

    /// Places the takes a crashed session's marker listed, and returns their names and what was
    /// left alone, for the Status line. `entries` say which track and beat a take belongs to;
    /// one that is gone or that a clip already names is skipped. The marker is
    /// untrusted: only a file directly in this song's machine `takes/` folder is touched, and
    /// never through a symlink. Not an undo step:
    /// an open has just cleared the stacks, and undoing the placement would orphan the file
    /// again; the song is marked changed, so leaving it asks to save.
    fn recover_takes(&mut self, entries: Vec<TakeEntry>) -> (Vec<String>, Vec<String>) {
        let (mut placed, mut left) = (Vec::new(), Vec::new());
        let undo_mark = self.undo_mark();
        let takes = crate::project::pieces::machine_folder_or_temp(
            self.save.home.dir(),
            self.save.project_id,
        )
        .join("takes");
        let plain_child = |folder: &Path, path: &Path| {
            path.parent() == Some(folder)
                && path
                    .symlink_metadata()
                    .map_or(true, |m| !m.file_type().is_symlink())
        };
        for entry in entries {
            if !plain_child(&takes, &entry.path) {
                left.push(entry.path.display().to_string());
                continue;
            }
            let file = entry.path.clone();
            // A clip of the project already names the file: its placement is in the song.
            if !file.is_file() || self.existing_sample_clip_id(&file).is_some() {
                continue;
            }
            // A header written seconds before the crash undersells the audio on disk.
            let _ = wav_writer::repair_header(&file);
            let frames = crate::audio::AudioFileDecoder::open(&file)
                .ok()
                .and_then(|d| d.frame_count())
                .unwrap_or(0);
            if frames == 0 {
                // A take that crashed in its first seconds has a header saying 0 frames and
                // audio behind it: nothing here can read that, so the file stays.
                let has_audio =
                    std::fs::metadata(&file).is_ok_and(|m| m.len() > wav_writer::WAV_HEADER_LEN);
                if has_audio {
                    left.push(format!("{} (its header says no audio)", file.display()));
                } else {
                    let _ = std::fs::remove_file(&entry.path);
                }
                continue;
            }
            let Ok(sample_id) = self.find_or_create_sample_clip(&file) else {
                continue;
            };
            let name = entry.path.file_stem().map_or_else(
                || "Recovered take".to_string(),
                |n| n.to_string_lossy().into_owned(),
            );
            let track_idx = match self
                .tracks
                .iter()
                .position(|t| t.id == entry.track_id && t.kind.supports_sample_clips())
            {
                Some(idx) => idx,
                None => {
                    let idx = self.add_track(crate::InstrumentKind::Recording);
                    self.tracks[idx].name = name.clone();
                    idx
                }
            };
            self.place_take_clip(
                track_idx,
                sample_id,
                entry.start_beat,
                entry.sample_rate,
                entry.trim_frames,
                frames,
            );
            // In the model now, not yet on disk: listed until the next write.
            match self
                .save
                .marker
                .takes
                .iter_mut()
                .find(|t| t.path == entry.path)
            {
                Some(slot) => *slot = entry,
                None => self.save.marker.takes.push(entry),
            }
            placed.push(name);
        }
        // The new tracks pushed steps of their own: undoing one would orphan its file again.
        while self.made_step_since(undo_mark) {
            self.undo.undo_stack.pop();
        }
        if !placed.is_empty() {
            crate::edit_history::note_edit();
        }
        (placed, left)
    }

    /// A clean exit, or a New project with nothing on disk yet.
    pub(crate) fn remove_session_marker(&mut self) {
        if self.save.marker.written_for.take().is_some() {
            remove_own_marker();
        }
    }

    /// Whether a live Slimphonic window other than this one has `dir` open.
    pub(crate) fn open_in_another_window(&self, dir: &Path) -> bool {
        let Some(sessions) = crate::settings::sessions_dir() else {
            return false;
        };
        session_marker::live_nonces_with_open(&sessions, dir)
            .into_iter()
            .any(|nonce| nonce != self.save.marker.nonce)
    }

    /// At start: a marker whose process is gone is a crashed session. The newest one that is not
    /// waiting reopens its project, unless the crash came while it was reopening; the others'
    /// projects stay reachable through Open Recent. A live marker is another window's.
    /// Whether there was a session to reopen, however that went.
    pub(crate) fn recover_crashed_session(&mut self) -> bool {
        let Some(sessions) = crate::settings::sessions_dir() else {
            return false;
        };
        let mut stale: Vec<_> = session_marker::read_all(&sessions)
            .into_iter()
            .filter(|(_, _, marker)| !marker.is_live())
            .collect();
        stale.sort_by_key(|(_, written, _)| std::cmp::Reverse(*written));
        let keep = std::time::Duration::from_secs(crate::settings::UNSAVED_KEEP_DAYS * 86_400);
        let newest = stale.iter().position(|(_, _, m)| m.stage != Stage::Waiting);
        let mut reopen = None;
        for (i, (path, written, marker)) in stale.into_iter().enumerate() {
            if Some(i) == newest {
                reopen = Some((path, marker));
            } else if marker.stage == Stage::Waiting && written.elapsed().is_ok_and(|a| a > keep) {
                let _ = std::fs::remove_file(path);
            } else {
                park(&sessions, marker);
            }
        }
        let Some((path, mut marker)) = reopen else {
            return false;
        };
        let dir = marker.project_dir.clone();
        let label = project_label(marker.package.as_deref().unwrap_or(&dir));
        if marker.stage == Stage::Reopening {
            park(&sessions, marker);
            self.status.warn(format!(
                "Slimphonic stopped while reopening {label}; File > Open Recent to try again"
            ));
            return true;
        }
        marker.stage = Stage::Reopening;
        if marker.write(&sessions).is_err() || !crate::project::pieces::is_project_dir(&dir) {
            park(&sessions, marker);
            return true;
        }
        let at = crate::project::pieces::last_saved(&dir).map(clock_label);
        self.save.marker.stale.push(path);
        // The working folder: `open_target` leads a package song to its package when that still
        // exists, and a package renamed since the crash does not break the reopen.
        if let Err(e) = self.open_path(dir) {
            self.save.marker.stale.clear();
            park(&sessions, marker);
            self.status.error(format!("Couldn't reopen {label}: {e}"));
            return true;
        }
        if self.save.read_only.is_some() {
            // Read-only recovers nothing: the crashed session's takes wait, parked, for an open
            // that can save them, and this window registers as a session of its own.
            self.save.marker.stale.clear();
            let waiting = !marker.takes.is_empty();
            park(&sessions, marker);
            self.sync_session_marker();
            if waiting {
                self.status.warn(format!(
                    "{label} stopped unexpectedly; its unsaved recordings wait until the song is opened writable"
                ));
            }
            return true;
        }
        let from = at.as_ref().map_or(String::new(), |t| format!(" from {t}"));
        let takes = self
            .recover_waiting_takes()
            .map_or(String::new(), |n| format!("; {n}"));
        self.status.warn(format!(
            "Recovered {label}{from}; the last few seconds may be missing{takes}"
        ));
        self.save.marker.title_suffix = at.map(|t| {
            (
                format!("recovered {t}"),
                self.ui_time + RECOVERED_SUFFIX_SECS,
            )
        });
        true
    }

    /// Once per frame, after everything drew: the opened song survived its first frame, so the
    /// crashed sessions' markers whose takes it recovered give way to this process's own.
    pub(crate) fn session_marker_frame(&mut self) {
        let old = std::mem::take(&mut self.save.marker.stale);
        if !old.is_empty() {
            for path in old {
                let _ = std::fs::remove_file(path);
            }
            self.sync_session_marker();
        }
    }

    /// The title's " - recovered 14:03": until the first Manual save or five minutes.
    pub(crate) fn title_suffix(&mut self) -> String {
        if self
            .save
            .marker
            .title_suffix
            .as_ref()
            .is_some_and(|(_, until)| self.ui_time >= *until)
        {
            self.save.marker.title_suffix = None;
        }
        let recovered = self.save.marker.title_suffix.as_ref();
        let read_only = self.save.read_only.as_ref();
        recovered
            .map(|(text, _)| format!(" ({text})"))
            .into_iter()
            .chain(read_only.map(|_| " (read-only)".to_string()))
            .collect()
    }

    /// A Manual save is the user keeping the recovered project.
    pub(crate) fn forget_recovered_suffix(&mut self) {
        if !self.save.safe_mode {
            self.save.marker.title_suffix = None;
        }
    }

    /// `--safe-mode <folder>`: opens the project with every plugin kept but not loaded.
    pub(crate) fn open_in_safe_mode(&mut self, dir: PathBuf) {
        self.save.safe_mode = true;
        self.save.safe_mode_kept = 0;
        let label = project_label(&dir);
        match self.open_path_keeping_safe_mode(dir) {
            Ok(()) => {
                self.status.warn(format!(
                    "Safe mode: {} plugins kept but not loaded; File > Open loads them again",
                    self.save.safe_mode_kept
                ));
                self.save.marker.title_suffix = Some(("safe mode".to_string(), f64::INFINITY));
            }
            Err(e) => {
                self.save.safe_mode = false;
                self.status
                    .error(format!("Couldn't open {label} in safe mode: {e}"));
            }
        }
    }

    /// `slimphonic <path>`: opens as File > Open does. A crashed session is not reopened over
    /// it; the Status line says that one is waiting.
    pub(crate) fn open_from_command_line(&mut self, path: PathBuf) {
        // Open Recent, the session marker and "already open" compare paths: no relative one,
        // `..` or link. A path that does not exist stays as typed, made absolute.
        let path = crate::platform::fs::canonicalize(&path)
            .or_else(|_| std::path::absolute(&path))
            .unwrap_or(path);
        let opened = self.open_project_reporting(path);
        if self.crashed_session_waiting() {
            let said = self
                .status
                .text()
                .map_or(String::new(), |t| format!("{t}  "));
            // Never below what is showing, which would drop it.
            let severity = if opened {
                Severity::Warn
            } else {
                Severity::Error
            };
            self.status.post(severity, format!("{said}{CRASH_WAITS}"));
        }
    }

    /// Whether a plain start would reopen a crashed session other than the open song's.
    fn crashed_session_waiting(&self) -> bool {
        let Some(sessions) = crate::settings::sessions_dir() else {
            return false;
        };
        let (dir, package) = (self.save.home.dir(), self.save.home.package());
        session_marker::read_all(&sessions)
            .iter()
            .any(|(_, _, m)| !m.is_live() && m.stage != Stage::Waiting && !m.names(dir, package))
    }

    /// Open, New and Save As: the next load is a normal one.
    pub(crate) fn leave_safe_mode(&mut self) {
        if self.save.safe_mode {
            self.save.safe_mode = false;
            self.save.marker.title_suffix = None;
        }
    }
}
