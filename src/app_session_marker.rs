//! The session marker's owner: writes it when the project home changes, removes it on a clean
//! exit, reopens the project a crashed session had open (once: a crash while reopening makes
//! the next start blank) and refuses a folder another live Slimphonic has open.
//! The file and its liveness test are `app_state/session_marker.rs`.

use crate::app_state::{session_marker, SessionMarker, Stage};
use crate::SlimphonicApp;
use std::path::Path;

/// How long the "recovered" title suffix stays when nothing is saved.
const RECOVERED_SUFFIX_SECS: f64 = 300.0;

/// Deletes this process's marker: the exit was clean. A free function so `main` can call it
/// once the window has closed.
pub(crate) fn remove_own_marker() {
    if let Some(sessions) = crate::settings::sessions_dir() {
        let _ = std::fs::remove_file(session_marker::file_for(&sessions, std::process::id()));
    }
}

/// The name a Status line gives a project folder: a hidden one is "Unsaved <date time>".
fn project_label(dir: &Path) -> String {
    let name = dir.file_name().map_or_else(
        || dir.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    if crate::settings::unsaved_root().is_some_and(|root| dir.parent() == Some(&root)) {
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
        if self.save.marker.written_for.as_ref() == Some(&home) {
            return;
        }
        match SessionMarker::own(home.clone(), Stage::Open).write(&sessions) {
            Ok(()) => self.save.marker.written_for = Some(home),
            Err(e) => eprintln!("Session marker not written: {e}"),
        }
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
        session_marker::read_all(&sessions)
            .into_iter()
            .any(|(_, _, m)| m.pid != std::process::id() && m.project_dir == dir && m.is_live())
    }

    /// The Status line a refused open shows.
    pub(crate) fn refuse_open_elsewhere(&mut self, dir: &Path) {
        self.status_message = Some(format!(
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
        let label = project_label(&dir);
        if marker.stage == Stage::Reopening {
            let _ = std::fs::remove_file(&path);
            self.status_message = Some(format!(
                "Slimphonic stopped while reopening {label}; File > Open Recent to try again"
            ));
            return;
        }
        marker.stage = Stage::Reopening;
        if marker.write(&sessions).is_err() || !crate::app_project_io::is_project_dir(&dir) {
            let _ = std::fs::remove_file(&path);
            return;
        }
        let at = std::fs::metadata(dir.join("project.json"))
            .and_then(|m| m.modified())
            .ok()
            .and_then(clock_label);
        self.save.marker.reopening_from = Some(path.clone());
        if let Err(e) = self.open_project(dir) {
            self.save.marker.reopening_from = None;
            let _ = std::fs::remove_file(&path);
            self.status_message = Some(format!("Couldn't reopen {label}: {e}"));
            return;
        }
        let from = at.as_ref().map_or(String::new(), |t| format!(" from {t}"));
        self.status_message = Some(format!(
            "Recovered {label}{from}; the last few seconds may be missing"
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
        self.save.marker.title_suffix = None;
    }
}
