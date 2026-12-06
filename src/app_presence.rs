//! Presence in the app: a saved song writes its people file and looks at the others'
//! (`project/presence.rs`); while another session has the song open, this window is read-only.
//! Read-only is enforced where the song folder is written: `save_project`, `autosave_blocked`,
//! Save As into the same folder, and arming or recording a take.

use crate::app_state::{session_marker, ProjectHome, StatusAction};
use crate::load_safety::LoadWarnings;
use crate::project::presence::{self, Seen};
use crate::SlimphonicApp;
use std::path::Path;

impl SlimphonicApp {
    /// Once per frame, before the autosave tick: follows the project home, looks at the folder
    /// every `POLL_SECS` while read-only, writes the heartbeat while writable.
    pub(crate) fn presence_frame(&mut self) {
        self.sync_presence();
        let (now, watch) = (self.ui_time, &self.save.presence);
        let Some(dir) = watch.dir.clone() else {
            return;
        };
        if self.save.read_only.is_some() {
            if now - watch.last_poll >= presence::POLL_SECS {
                self.save.presence.last_poll = now;
                self.look_at(&dir, false);
            }
        } else if now - watch.last_beat >= presence::HEARTBEAT_SECS {
            self.write_people_file();
        }
    }

    /// Sets presence up for a song folder the home has moved to (an open, a Save As, New).
    fn sync_presence(&mut self) {
        let want = match &self.save.home {
            ProjectHome::Saved(dir) => Some(dir),
            _ => None,
        };
        if self.save.presence.dir.as_ref() != want {
            self.restart_presence();
        }
    }

    /// Leaves the song presence was set up for and looks at the one the home names now.
    pub(crate) fn restart_presence(&mut self) {
        self.leave_presence();
        self.save.read_only = None;
        self.save.presence.dir = match &self.save.home {
            ProjectHome::Saved(dir) => Some(dir.clone()),
            _ => None,
        };
        if let Some(dir) = self.save.presence.dir.clone() {
            self.save.presence.last_poll = self.ui_time;
            self.look_at(&dir, true);
        }
    }

    /// Removes this window's people file: the song is closed or left.
    pub(crate) fn leave_presence(&mut self) {
        if let Some(dir) = self.save.presence.wrote_in.take() {
            presence::remove(&dir, self.save.marker.nonce);
        }
    }

    /// Reads the folder: read-only while someone else has the song open, writable (and
    /// written) when nobody does. `opening` posts the Status line of a read-only open.
    fn look_at(&mut self, dir: &Path, opening: bool) {
        let nonce = self.save.marker.nonce;
        let mut warnings = LoadWarnings::default();
        let mut others = presence::others(dir, nonce, &mut warnings);
        let live = crate::settings::sessions_dir()
            .map(|sessions| session_marker::live_nonces_with_open(&sessions, dir))
            .unwrap_or_default();
        // A window of this computer that died left its file: ours to clear.
        let host = self.save.presence.host.clone();
        others.retain(|o| {
            let dead = o.host == host && !live.contains(&o.nonce);
            if dead {
                presence::remove(dir, o.nonce);
            }
            !dead
        });
        let seen = self
            .save
            .presence
            .status(self.ui_time, &others, |n| live.contains(&n));
        match seen {
            Seen::Alone => {
                let was = self.save.read_only.take();
                self.write_people_file();
                if let Some(was) = was {
                    self.status.info(format!(
                        "The song is no longer open {}: you can edit",
                        was.open_where()
                    ));
                }
            }
            seen => {
                if opening {
                    let text = match &seen {
                        Seen::Checking { host } => {
                            format!("Checking whether {host} still has this open…")
                        }
                        _ => format!(
                            "{} is open {}: read-only here",
                            crate::app_session_marker::project_label(dir),
                            seen.open_where()
                        ),
                    };
                    self.status.offer(text, StatusAction::OpenAnyway);
                }
                self.save.read_only = Some(seen);
            }
        }
        if let Some(text) = warnings.into_status_message("People files") {
            self.status.warn(text);
        }
    }

    fn write_people_file(&mut self) {
        let Some(dir) = self.save.presence.dir.clone() else {
            return;
        };
        let nonce = self.save.marker.nonce;
        let watch = &mut self.save.presence;
        watch.counter += 1;
        watch.last_beat = self.ui_time;
        match presence::write(&dir, nonce, &watch.host, watch.counter) {
            Ok(()) => watch.wrote_in = Some(dir),
            Err(e) => self.status.warn(format!(
                "Others cannot see that you have this song open: {e}"
            )),
        }
    }

    /// "Open anyway": writable now. The other session is not told; the last save wins.
    pub(crate) fn open_anyway(&mut self) {
        if self.save.read_only.take().is_some() {
            self.write_people_file();
        }
    }

    /// The refusal of every write into the song folder while read-only.
    pub(crate) fn read_only_refusal(&self) -> Option<String> {
        self.save.read_only.as_ref().map(|seen| {
            format!(
                "Read-only: the song is open {}. Use Save As, or Open anyway.",
                seen.open_where()
            )
        })
    }

    /// Arming or recording while read-only is refused, so no take is made that Save cannot keep.
    pub(crate) fn refuse_if_read_only(&mut self) -> bool {
        let refusal = self.read_only_refusal();
        if let Some(text) = &refusal {
            self.status.warn(text.clone());
        }
        refusal.is_some()
    }
}
