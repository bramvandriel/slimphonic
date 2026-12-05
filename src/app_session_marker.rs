//! The session marker's owner: writes it when the project home changes, removes it on a clean
//! exit, reopens the project a crashed session had open (once: a crash while reopening makes
//! the next start blank) and refuses a folder another live Slimphonic has open.
//! The file and its liveness test are `app_state/session_marker.rs`.

use crate::app_state::{session_marker, SessionMarker, Stage, TakeEntry, TrackedTake};
use crate::SlimphonicApp;
use std::path::{Path, PathBuf};

/// The track id of a take no marker listed: it matches no track, so the take gets a new one.
const NO_TRACK: u64 = u64::MAX;

/// How long the "recovered" title suffix stays when nothing is saved.
const RECOVERED_SUFFIX_SECS: f64 = 300.0;

thread_local! {
    /// Set when the app exits with a take still recording (an exit nobody could refuse): its
    /// marker stays, so the next start recovers the take. The GUI thread runs both the exit and
    /// the removal after it.
    static KEEP_MARKER_FOR_TAKES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(crate) fn keep_marker_for_recovery() {
    KEEP_MARKER_FOR_TAKES.set(true);
}

/// Deletes this process's marker: the exit was clean. A free function so `main` can call it
/// once the window has closed.
pub(crate) fn remove_own_marker() {
    if KEEP_MARKER_FOR_TAKES.get() {
        return;
    }
    if let Some(sessions) = crate::settings::sessions_dir() {
        let _ = std::fs::remove_file(session_marker::file_for(&sessions, std::process::id()));
    }
}

/// The name a Status line gives a project folder: a hidden one is "Unsaved <date time>".
fn project_label(dir: &Path) -> String {
    let name = crate::project::pieces::shown_folder_name(dir);
    if crate::settings::is_unsaved_dir(dir) {
        crate::settings::unsaved_label(&name)
    } else {
        name
    }
}

/// "14:03" on the local clock.
fn clock_label(time: std::time::SystemTime) -> Option<String> {
    let t = crate::platform::stdout::local_time(time)?;
    Some(format!("{:02}:{:02}", t.hour, t.minute))
}

impl SlimphonicApp {
    /// Brings the marker file in line with the project home: written once the folder exists
    /// (a hidden folder appears with its first write), gone while there is no project on disk.
    /// Held back while a crashed session's project reopens (`session_marker_frame` finishes).
    pub(crate) fn sync_session_marker(&mut self) {
        let Some(sessions) = crate::settings::sessions_dir() else {
            return;
        };
        if self.save.marker.reopening_from.is_some() {
            return;
        }
        let home = self.save.home.dir().to_path_buf();
        if !home.is_dir() {
            self.remove_session_marker();
            return;
        }
        let takes: Vec<TakeEntry> = self
            .save
            .marker
            .takes
            .iter()
            .map(|t| t.entry.clone())
            .collect();
        if self.save.marker.written_for.as_ref() == Some(&home)
            && self.save.marker.written_takes == takes
        {
            return;
        }
        let mut marker = SessionMarker::own(home.clone(), Stage::Open);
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
        self.save.marker.takes.push(TrackedTake {
            entry,
            placed: false,
        });
        self.sync_session_marker();
    }

    /// A finished take is about to move to `to` in `samples/`: the marker names it (and is
    /// written at once) before the file moves, so a crash finds it in one of two places.
    pub(crate) fn name_take_final_path_in_marker(&mut self, take: &Path, to: &Path) {
        for tracked in self
            .save
            .marker
            .takes
            .iter_mut()
            .filter(|t| t.entry.path == take)
        {
            tracked.entry.final_path = Some(to.to_path_buf());
        }
        self.sync_session_marker();
    }

    /// The take's placement exists in the model: the marker names it, so recovery does not
    /// place the take a second time.
    pub(crate) fn name_take_instance_in_marker(&mut self, take: &Path, instance_id: u64) {
        for tracked in self
            .save
            .marker
            .takes
            .iter_mut()
            .filter(|t| t.entry.path == take)
        {
            tracked.entry.instance_id = Some(instance_id);
        }
        self.sync_session_marker();
    }

    /// A take that holds no audio is not worth recovering: its entry goes at once.
    pub(crate) fn drop_take_from_marker(&mut self, take: &Path) {
        self.save.marker.takes.retain(|t| t.entry.path != take);
        self.sync_session_marker();
    }

    /// The take's clip is in the model; the next write of the project drops its entry.
    pub(crate) fn mark_take_placed(&mut self, path: &Path) {
        for take in &mut self.save.marker.takes {
            if take.entry.path == path {
                take.placed = true;
            }
        }
    }

    /// A running take's start is resolved after it began: its entry follows, once per change.
    pub(crate) fn refresh_marker_takes(&mut self) {
        let mut changed = false;
        for tracked in self.save.marker.takes.iter_mut().filter(|t| !t.placed) {
            let Some(take) = self.takes.active_takes.get(&tracked.entry.track_id) else {
                continue;
            };
            if take.writer.path() != tracked.entry.path {
                continue;
            }
            if tracked.entry.start_beat != take.start_beat
                || tracked.entry.trim_frames != take.trim_frames
            {
                tracked.entry.start_beat = take.start_beat;
                tracked.entry.trim_frames = take.trim_frames;
                changed = true;
            }
        }
        if changed {
            self.sync_session_marker();
        }
    }

    /// Places the takes this song's machine `takes/` folder holds that no clip names, and
    /// returns their names and what was left alone, for the Status line. `entries` is a
    /// crashed session's marker: it says which track and beat a take belongs to; a file it does
    /// not list lands at beat 0 on a new Recording track named after it. The marker is
    /// untrusted: only a file directly in this song's machine `takes/` folder and a final path
    /// directly in its `samples/` are touched, and never through a symlink. Not an undo step:
    /// an open has just cleared the stacks, and undoing the placement would orphan the file
    /// again; the song is marked changed, so leaving it asks to save.
    pub(crate) fn adopt_loose_takes(
        &mut self,
        mut entries: Vec<TakeEntry>,
    ) -> (Vec<String>, Vec<String>) {
        let (mut placed, mut left) = (Vec::new(), Vec::new());
        let undo_mark = self.undo_mark();
        let samples = crate::project::samples_dir(self.save.home.dir());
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
        let mut loose: Vec<PathBuf> = std::fs::read_dir(&takes)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .map(|e| e.path())
            .filter(|p| crate::file_kind::FileKind::Audio.is(p))
            .collect();
        loose.sort();
        for path in loose {
            // A running take's own file, one the marker lists, or one a clip already names.
            let writing = self
                .save
                .marker
                .takes
                .iter()
                .any(|t| t.entry.path == path && !t.placed);
            if writing
                || entries.iter().any(|e| e.path == path)
                || self.existing_sample_clip_id(&path).is_some()
            {
                continue;
            }
            let sample_rate = crate::audio::AudioFileDecoder::open(&path)
                .ok()
                .and_then(|d| d.sample_rate())
                .unwrap_or(44_100);
            entries.push(TakeEntry {
                path,
                final_path: None,
                instance_id: None,
                track_id: NO_TRACK,
                start_beat: 0.0,
                sample_rate,
                trim_frames: 0,
            });
        }
        for mut entry in entries {
            if !plain_child(&takes, &entry.path)
                || entry
                    .final_path
                    .as_ref()
                    .is_some_and(|f| !plain_child(&samples, f))
            {
                left.push(entry.path.display().to_string());
                continue;
            }
            // Exactly two places: the final path (the move happened) or the machine folder.
            let at_final = entry.final_path.clone().filter(|p| p.is_file());
            let Some(file) = at_final.or_else(|| Some(entry.path.clone()).filter(|p| p.is_file()))
            else {
                continue;
            };
            // A header written seconds before the crash undersells the audio on disk. Only a
            // take still in the machine's folder is in progress: a file in the song's samples
            // is finished and the marker is untrusted.
            if file == entry.path {
                let _ = wav_writer::repair_header(&file);
            }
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
                } else if entry.track_id != NO_TRACK {
                    // The marker said it recorded; a file nobody listed is left as found.
                    let _ = std::fs::remove_file(&entry.path);
                }
                continue;
            }
            // The take's own placement is in the project already (the same file may carry
            // another take's placement too).
            let held = entry.instance_id.is_some_and(|id| {
                self.tracks
                    .iter()
                    .any(|t| t.sample_instances.iter().any(|i| i.id == id))
            });
            let file = if file.starts_with(&samples) {
                // An interrupted move may have left its source behind.
                let _ = std::fs::remove_file(&entry.path);
                file
            } else if held {
                continue;
            } else {
                // Still in this machine's folder: it goes into the song like a finished take,
                // tracked first so the marker names its final path before the move.
                self.save.marker.takes.push(TrackedTake {
                    entry: entry.clone(),
                    placed: false,
                });
                self.bring_take_into_song(&file)
            };
            if held {
                continue;
            }
            entry.final_path = file.starts_with(&samples).then(|| file.clone());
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
            entry.instance_id = self.place_take_clip(
                track_idx,
                sample_id,
                entry.start_beat,
                entry.sample_rate,
                entry.trim_frames,
                frames,
            );
            // In the model now, not yet on disk: listed until the next write.
            let tracked = TrackedTake {
                entry,
                placed: true,
            };
            let known = |t: &TrackedTake| t.entry.path == tracked.entry.path;
            match self.save.marker.takes.iter_mut().find(|t| known(t)) {
                Some(slot) => *slot = tracked,
                None => self.save.marker.takes.push(tracked),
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
        session_marker::live_pids_with_open(&sessions, dir)
            .into_iter()
            .any(|pid| pid != std::process::id())
    }

    /// The Status line a refused open shows.
    pub(crate) fn refuse_open_elsewhere(&mut self, dir: &Path) {
        self.status.warn(format!(
            "{} is open in another Slimphonic window",
            project_label(dir)
        ));
    }

    /// At start: a marker whose process is gone is a crashed session. Its project reopens
    /// unless the crash came while it was reopening; a live marker is another window's.
    pub(crate) fn recover_crashed_session(&mut self) {
        let Some(sessions) = crate::settings::sessions_dir() else {
            return;
        };
        let mut stale: Vec<_> = session_marker::read_all(&sessions)
            .into_iter()
            .filter(|(_, _, marker)| !marker.is_live())
            .collect();
        // Newest first; the others' projects stay reachable through Open Recent.
        stale.sort_by_key(|(_, written, _)| std::cmp::Reverse(*written));
        let mut stale = stale.into_iter();
        let Some((path, _, mut marker)) = stale.next() else {
            return;
        };
        for (older, _, _) in stale {
            let _ = std::fs::remove_file(older);
        }
        let dir = marker.project_dir.clone();
        let label = project_label(marker.package.as_deref().unwrap_or(&dir));
        if marker.stage == Stage::Reopening {
            let _ = std::fs::remove_file(&path);
            self.status.warn(format!(
                "Slimphonic stopped while reopening {label}; File > Open Recent to try again"
            ));
            return;
        }
        marker.stage = Stage::Reopening;
        if marker.write(&sessions).is_err() || !crate::project::pieces::is_project_dir(&dir) {
            let _ = std::fs::remove_file(&path);
            return;
        }
        let at = crate::project::pieces::last_saved(&dir).and_then(clock_label);
        self.save.marker.reopening_from = Some(path.clone());
        if let Err(e) = self.open_path(dir) {
            self.save.marker.reopening_from = None;
            let _ = std::fs::remove_file(&path);
            self.status.error(format!("Couldn't reopen {label}: {e}"));
            return;
        }
        let from = at.as_ref().map_or(String::new(), |t| format!(" from {t}"));
        let (takes, left) = self.adopt_loose_takes(std::mem::take(&mut marker.takes));
        let mut takes = match takes.len() {
            0 => String::new(),
            1 => format!("; recovered take {}", takes[0]),
            n => format!("; {n} takes placed ({})", takes.join(", ")),
        };
        if !left.is_empty() {
            takes.push_str(&format!("; left alone: {}", left.join(", ")));
        }
        self.status.warn(format!(
            "Recovered {label}{from}; the last few seconds may be missing{takes}"
        ));
        self.save.marker.title_suffix = at.map(|t| {
            (
                format!("recovered {t}"),
                self.ui_time + RECOVERED_SUFFIX_SECS,
            )
        });
    }

    /// Once per frame, after everything drew: the reopened project survived its first frame,
    /// so the crashed session's marker gives way to this process's own.
    pub(crate) fn session_marker_frame(&mut self) {
        if let Some(old) = self.save.marker.reopening_from.take() {
            let _ = std::fs::remove_file(old);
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
        self.save
            .marker
            .title_suffix
            .as_ref()
            .map_or(String::new(), |(text, _)| format!(" ({text})"))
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

    /// Open, New and Save As: the next load is a normal one.
    pub(crate) fn leave_safe_mode(&mut self) {
        if self.save.safe_mode {
            self.save.safe_mode = false;
            self.save.marker.title_suffix = None;
        }
    }
}
