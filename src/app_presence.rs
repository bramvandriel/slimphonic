//! Presence in the app: a saved song writes its people file and looks at the others'
//! (`project/presence.rs`); while another session has the song open, this window is read-only.
//! Read-only is enforced where the song folder is written: `save_project`, `autosave_blocked`,
//! Save As into the same folder, arming or recording a take, and every other user action that
//! writes there (`writable_song_dir`: Clean Up, deleting or renaming a sample, bake, Send to
//! Drum Kit, a version); the purge of `samples/.cleaned/` skips the folder silently.

use crate::app_state::{ProjectHome, Severity, StatusAction};
use crate::collab::folder_worker;

use crate::load_safety::LoadWarnings;
use crate::project::pieces::PieceOnDisk;
use crate::project::presence::{self, Other, Seen};
use crate::SlimphonicApp;
use std::path::{Path, PathBuf};

/// The pinned Status notice of a read-only song: a state, so it stays until the state ends.
const READ_ONLY_NOTICE: &str = "presence";
/// How soon a frame looks for the folder worker's answer, and for how long: a folder that hangs
/// is waited for at the poll's pace.
const ANSWER_SECS: f64 = 0.1;
const ANSWER_GIVE_UP_SECS: f64 = 1.0;

impl SlimphonicApp {
    /// Once per frame, before the autosave tick: follows the project home, looks at the folder
    /// every `POLL_SECS` while read-only, writes the heartbeat while writable. Returns when
    /// the next frame is due.
    pub(crate) fn presence_frame(&mut self) -> Option<f64> {
        self.sync_presence();
        let (now, watch) = (self.ui_time, &self.save.presence);
        let dir = watch.dir.clone()?;
        if self.save.read_only.is_some() {
            if now - watch.last_poll >= presence::POLL_SECS {
                self.save.presence.last_poll = now;
                self.look_at(&dir, false);
            }
            Some(presence::POLL_SECS)
        } else {
            let beat = now - watch.last_beat >= presence::HEARTBEAT_SECS;
            if beat {
                self.write_people_file();
            }
            self.take_folder_news(&dir);
            // Also alone: two people who open the song find each other within one poll.
            let folder = &mut self.save.folder;
            if beat || now >= folder.due_at {
                folder.ask(&dir, self.save.marker.nonce, now);
            }
            let mut due = presence::HEARTBEAT_SECS - (now - self.save.presence.last_beat);
            due = due.min(folder.due_at - now);
            // The answer comes between frames: look for it soon, but only while it is young.
            if folder.waiting && now - folder.asked_at < ANSWER_GIVE_UP_SECS {
                due = due.min(ANSWER_SECS);
            }
            Some(due.max(0.0))
        }
    }

    /// Sets presence up for a song folder the home has moved to (an open, a Save As, New). The
    /// open calls it before anything is recovered into the song or purged from it.
    pub(crate) fn sync_presence(&mut self) {
        let want = match &self.save.home {
            ProjectHome::Saved(dir) => Some(dir),
            _ => None,
        };
        if self.save.presence.dir.as_ref() == want {
            return;
        }
        let want = want.cloned();
        self.leave_presence();
        // Also from a folder my people file never reached.
        self.save.locks.others.clear();
        (self.save.locks.file, self.save.locks.pending) = Default::default();
        self.save.read_only = None;
        self.status.unpin(READ_ONLY_NOTICE);
        self.save.presence.warned.clear();
        self.save.presence.forget();
        self.save.folder = Default::default();
        self.save.presence.dir = want.clone();
        if let Some(dir) = want {
            self.save.presence.last_poll = self.ui_time;
            self.look_at(&dir, true);
        }
    }

    /// Removes this window's people file and frees its locks: the song is closed or left.
    pub(crate) fn leave_presence(&mut self) {
        if let Some(dir) = self.save.presence.wrote_in.take() {
            presence::remove(&dir, self.save.marker.nonce);
            self.free_my_locks(&dir);
        }
    }

    /// Whether the person with collaborator id `id` has the song open now, by a fresh read.
    pub(crate) fn is_present(&mut self, dir: &Path, id: u64) -> bool {
        self.see_people(dir, &mut LoadWarnings::default());
        self.save.presence.people.iter().any(|p| p.id == id)
    }

    /// Reads the people files and what they add up to (`take_people`). A read-only window at
    /// every look, a writer where a decision needs it fresh; its periodic look is the worker's.
    fn see_people(&mut self, dir: &Path, warnings: &mut LoadWarnings) -> Seen {
        let nonce = self.save.marker.nonce;
        let warned = &mut self.save.presence.warned;
        let (others, live) = folder_worker::read_people(dir, nonce, warned, warnings);
        self.take_people(dir, others, &live, self.ui_time)
    }

    /// The folder worker's answer, once a frame: what `see_people` and `reread_others` do after
    /// they have read, dated from when it was asked. The pieces the session does not know yet are
    /// kept for the install to come (`FolderWatch::pieces`).
    fn take_folder_news(&mut self, dir: &Path) {
        let Some(news) = self.save.folder.take() else {
            return;
        };
        let at = self.save.folder.asked_at;
        self.take_people(dir, news.people, &news.live, at);
        self.take_locks(news.locks, at);
        let (written, pieces) = (&self.save.autosave.written, &mut self.save.folder.pieces);
        pieces.extend(news.pieces);
        pieces.retain(|_, read| match read {
            PieceOnDisk::Read {
                files, have, of, ..
            } if have == of => !files
                .first()
                .is_some_and(|(file, hash)| written.knows(&dir.join(file), *hash)),
            _ => true,
        });
    }

    /// Updates what the watch has seen of the people files `others` at `now` (`Watch::seen` and
    /// `people`, which "gone" and the name tags judge by): what they add up to.
    fn take_people(&mut self, dir: &Path, mut others: Vec<Other>, live: &[u64], now: f64) -> Seen {
        // A window of this computer that died left its file: ours to clear.
        let watch = &self.save.presence;
        others.retain(|o| {
            let dead = watch.is_here(o) && !live.contains(&o.nonce);
            if dead {
                presence::remove(dir, o.nonce);
            }
            !dead
        });
        let seen = self
            .save
            .presence
            .status(now, &others, |n| live.contains(&n));
        // A file judged gone (silent for 150 s) is deleted, so no later open waits for it; a
        // session alive after all rewrites its whole file at its next heartbeat.
        for gone in others.iter().filter(|o| self.save.presence.is_gone(now, o)) {
            presence::remove(dir, gone.nonce);
        }
        seen
    }

    /// Reads the folder: read-only while someone else has the song open, writable (and
    /// written) when nobody does. `opening` posts the Status line of a read-only open.
    fn look_at(&mut self, dir: &Path, opening: bool) {
        let mut warnings = LoadWarnings::default();
        let seen = self.see_people(dir, &mut warnings);
        if opening || self.save.read_only.is_none() {
            if let Some(text) = warnings.into_status_message("People files") {
                self.status.warn(text);
            }
        }
        match seen {
            Seen::Alone => {
                let was = self.save.read_only.take();
                self.status.unpin(READ_ONLY_NOTICE);
                self.write_people_file();
                self.reread_others();
                if was.is_some() {
                    let text = "Nobody else has the song open any more: you can edit";
                    self.status.info(text);
                }
            }
            seen => {
                self.status.pin(
                    READ_ONLY_NOTICE,
                    Severity::Info,
                    seen.text().to_string(),
                    Some(StatusAction::OpenAnyway),
                );
                self.save.read_only = Some(seen);
            }
        }
    }

    /// The Collaboration dialog (Settings > Collaboration…) while `dialogs.person_name` holds
    /// its draft: the field, Save (or Enter) and Cancel (or Escape). Saving sets my name, which
    /// my people file says at once and my lock file at the next frame.
    pub(crate) fn draw_collaboration_dialog(&mut self, ctx: &eframe::egui::Context) {
        use eframe::egui;
        let Some(mut name) = self.dialogs.person_name.take() else {
            return;
        };
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            return;
        }
        let (mut save, mut cancel) = (false, false);
        crate::ui::widgets::modal_window(ctx, egui::Id::new("collaboration"), "Collaboration")
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Your name");
                    let field = crate::ui::widgets::flat_field(ui, |ui| {
                        let edit = egui::TextEdit::singleline(&mut name)
                            .char_limit(crate::settings::NAME_MAX_CHARS);
                        ui.add(edit)
                    });
                    save = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if ui.memory(|m| m.focused().is_none()) {
                        field.request_focus();
                    }
                });
                ui.label("Others see this name when they work on the same song.");
                ui.horizontal(|ui| {
                    save |= crate::ui::pill_button(ui, "Save").clicked();
                    cancel = crate::ui::pill_button(ui, "Cancel").clicked();
                });
            });
        if !save && !cancel {
            self.dialogs.person_name = Some(name);
        } else if save {
            if let Err(e) = crate::settings::save_person_name(&name) {
                self.status.warn(format!("Could not save your name: {e}"));
            }
            self.save.presence.name = crate::settings::person_name();
            if self.save.presence.wrote_in.is_some() {
                self.write_people_file();
            }
        }
    }

    fn write_people_file(&mut self) {
        let Some(dir) = self.save.presence.dir.clone() else {
            return;
        };
        let (nonce, id) = (self.save.marker.nonce, self.save.locks.me());
        let watch = &mut self.save.presence;
        watch.counter += 1;
        watch.last_beat = self.ui_time;
        match presence::write(&dir, nonce, id, watch) {
            Ok(()) => watch.wrote_in = Some(dir),
            Err(e) => self.status.warn(format!(
                "Others cannot see that you have this song open: {e}"
            )),
        }
    }

    /// "Open anyway": writable now. The other session is not told; the last save wins.
    pub(crate) fn open_anyway(&mut self) {
        if self.save.read_only.take().is_some() {
            self.status.unpin(READ_ONLY_NOTICE);
            self.write_people_file();
            self.reread_others();
        }
    }

    /// The refusal of every write into the song folder while read-only.
    pub(crate) fn read_only_refusal(&self) -> Option<String> {
        self.save.read_only.as_ref().map(|seen| {
            let sentence = seen.text().trim_end_matches('…');
            format!("{sentence}. Use Save As, or Open anyway.")
        })
    }

    /// The song folder a user action may write into, or the refusal while read-only: the one
    /// guard of every such action, so a window that is not the song's writer changes nothing.
    pub(crate) fn writable_song_dir(&self) -> Result<PathBuf, String> {
        match self.read_only_refusal() {
            Some(refusal) => Err(refusal),
            None => Ok(self.save.home.dir().to_path_buf()),
        }
    }

    /// A rename of `path` inside the song folder is refused while read-only: the other window
    /// holds references to the old name.
    pub(crate) fn refuse_inside_a_read_only_song(&self, path: &Path) -> Result<(), String> {
        match self.save.home.saved() {
            Some(song) if crate::app_sample_folders::lies_in(path, song) => {
                self.writable_song_dir().map(|_| ())
            }
            _ => Ok(()),
        }
    }

    /// Arming or recording while read-only is refused, so no take is made that Save cannot keep.
    pub(crate) fn refuse_if_read_only(&mut self) -> bool {
        let refusal = self.writable_song_dir().err();
        if let Some(text) = &refusal {
            self.status.warn(text.clone());
        }
        refusal.is_some()
    }
}
