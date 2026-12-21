//! Locks in the app: the first edit of a piece of a saved song writes it into this
//! installation's lock file as held, before the piece is saved (`collab/locks.rs` holds the
//! rule); a piece that is saved and has rested `REST_SECS` (no edit, no editor open on it) is
//! freed by itself (`rest_pieces`), leaving the song frees everything. The pieces another
//! installation holds are kept in `MyLocks::others` and asked through `edit_refusal`; a Lane,
//! a Sound, the Master, the Song and a Clip refuse an edit so far (`refuse_lane_edit`,
//! `refuse_if_held`, `refuse_clip_edit`; `close_held_editors` runs where the table is
//! rebuilt), and a held piece edited anyway is not written: a save skips it and says so once
//! (`MyLocks::diverged`, `note_diverged`).
//!
//! Accepted: the look can be about 1.25 s late while the app idles, so can the lock; a damaged
//! `settings.json`, or two first launches at the same moment, can leave one orphaned lock file
//! whose pieces read held until a take-over, and leaving an app that never took frees nothing
//! then; two windows of one installation forced writable by "Open anyway" share one lock file
//! and the one that leaves first frees both, and one's rest frees the other's pieces and may
//! write over its lock entries; an edit in the first 0.25 s after a read-only open
//! is part of the baseline; a hostile free entry at the generation cap ties with a capped take.

use crate::app_state::{
    AfterSave, ChangePair, ProjectHome, Severity, StatusAction, TakeOverQuestion,
};
use crate::collab::locks::{self, LockFile, Touched};
use crate::editor_window::EditorWindow;
use crate::load_safety::LoadWarnings;
use crate::project::pieces::{Hash, PieceName};
use crate::{ClipRef, SlimphonicApp};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

const DIVERGED_NOTICE: &str = "diverged";
pub(crate) const SET_ASIDE_NOTICE: &str = "set_aside";

impl SlimphonicApp {
    /// Takes every piece the last look listed whose holder is nobody. Only the writer of a
    /// saved song takes: not an unsaved song, not a package, not a read-only window.
    pub(crate) fn take_listed_pieces(&mut self) {
        let Some(dir) = self.lock_dir() else {
            return;
        };
        // Taken out: a look that did not run leaves no list to go through again.
        let changed = std::mem::take(&mut self.save.pieces.changed);
        for piece in &changed {
            self.save.locks.touch(piece, self.ui_time);
        }
        self.write_locks(&dir, &changed);
    }

    /// Every frame: a Lane with a running take is held and flagged recording, at once, and the
    /// flag goes when the take has ended, however it ended.
    pub(crate) fn publish_recording(&mut self) {
        if let Some(dir) = self.lock_dir() {
            self.write_locks(&dir, &[]);
        }
    }

    /// The Lanes whose take runs here and that no other holds: their file names.
    pub(crate) fn recording_lanes(&self) -> BTreeSet<String> {
        let takes = &self.takes;
        let lanes = takes.active_takes.keys().chain(takes.midi_takes.keys());
        let others = &self.save.locks.others;
        let lanes = lanes.map(|id| PieceName::Lane(*id));
        lanes
            .filter(|lane| !others.contains_key(lane))
            .map(|lane| lane.file())
            .collect()
    }

    /// Takes the free pieces of `changed` and of the recording Lanes and writes my lock file with
    /// the recording flags; nothing when it holds all of them already. What could not be written
    /// waits in `untaken` for the next call, which comes every frame.
    fn write_locks(&mut self, dir: &Path, changed: &[String]) {
        let recording = self.recording_lanes();
        let locks = &mut self.save.locks;
        locks.untaken.extend(changed.iter().cloned());
        let held = locks
            .untaken
            .iter()
            .chain(&recording)
            .all(|piece| locks.file.holds(piece));
        // A changed name rewrites my file, once there is a file.
        let named = locks.file.pieces.is_empty() || locks.file.name == self.save.presence.name;
        let current = locks.pending.is_empty() && !locks.stale;
        if held && named && current && locks.file.flags_are(&recording) {
            locks.untaken.clear();
            return;
        }
        if self.ui_time < locks.retry_at {
            return;
        }
        let wanted = std::mem::take(&mut locks.untaken);
        let (mut files, me, on_disk) = self.read_locks(dir);
        for piece in wanted.iter().chain(&recording) {
            locks::take(&mut files, me, piece);
        }
        locks::set_recording(&mut files, me, &recording);
        locks::record(
            &mut files,
            me,
            &self.written_content(dir, &self.save.locks.pending),
        );
        // A take edits its Lane: it rests once the take's clip is saved.
        for lane in &recording {
            self.save.locks.touch(lane, self.ui_time);
        }
        if self.store_locks(dir, files, me, on_disk.as_ref()) {
            self.save.locks.pending.clear();
        } else {
            self.save.locks.untaken = wanted;
        }
    }

    /// The hash of each of the piece files `names` as this session last read or wrote it.
    fn written_content(&self, dir: &Path, names: &BTreeSet<String>) -> BTreeMap<String, Hash> {
        let written = &self.save.autosave.written;
        let hash = |name: &String| Some((name.clone(), written.hash_of(&dir.join(name))?));
        names.iter().filter_map(hash).collect()
    }

    /// Every lock file of the song, mine pruned of what another's entry beats: the files, my id
    /// and my file as it was on disk.
    fn read_locks(&mut self, dir: &Path) -> (BTreeMap<u64, LockFile>, u64, Option<LockFile>) {
        self.save.folder.fence();
        let locks = &mut self.save.locks;
        let me = locks.me();
        let mut warnings = LoadWarnings::default();
        // No cap on the number of files: a cap could hide a live person's file behind junk.
        let mut files = locks::read(dir, &mut locks.warned, &mut warnings);
        let on_disk = files.get(&me).cloned();
        // My memory decides: an older copy of my file (a backup, a sync) is written over.
        locks::keep_memory(&mut files, me, &locks.file);
        locks::prune(&mut files, me);
        if let Some(text) = warnings.into_status_message("Lock files") {
            self.status.warn(text);
        }
        (files, me, on_disk)
    }

    /// Rebuilds `others` from `files` and writes my file unless it is `on_disk` already; whether
    /// it is on disk now. Only a file that is on disk replaces the cache; a failed write is said
    /// and tried again by the next `write_locks` after `POLL_SECS`.
    fn store_locks(
        &mut self,
        dir: &Path,
        mut files: BTreeMap<u64, LockFile>,
        me: u64,
        on_disk: Option<&LockFile>,
    ) -> bool {
        let pieces = self.song_pieces();
        let (now, save) = (self.ui_time, &mut self.save);
        save.locks.others = locks::held_by_others(&files, me, &save.presence.name, pieces);
        let mut mine = files.remove(&me).unwrap_or_default();
        mine.name = save.presence.name.clone();
        mine.host = save.presence.host.clone();
        let written = if on_disk == Some(&mine) {
            Ok(())
        } else {
            locks::write(dir, me, &mine)
        };
        let ok = written.is_ok();
        save.folder.fence();
        match written {
            Ok(()) => {
                save.locks.file = mine;
                save.locks.stale = false;
            }
            Err(e) => {
                save.locks.retry_at = now + crate::project::presence::POLL_SECS;
                self.status
                    .warn(format!("Others cannot see what you are editing: {e}"));
            }
        }
        self.close_held_editors();
        ok
    }

    /// What follows a save that leaves a song: a quit, New or Open goes on unless the save left
    /// pieces unwritten, then it asks first (`draw_diverged_leave_question`).
    pub(crate) fn leave_unless_diverged(&mut self, ctx: &egui::Context, then: AfterSave) {
        if self.save.locks.diverged.is_empty() {
            self.finish_leaving(ctx, then);
        } else {
            self.dialogs.diverged_leave = Some(then);
        }
    }

    /// The question of `leave_unless_diverged`, with the pinned notice's text.
    pub(crate) fn draw_diverged_leave_question(&mut self, ctx: &egui::Context) {
        let (title, anyway) = match self.dialogs.diverged_leave {
            None => return,
            Some(AfterSave::Quit) => ("Quit Slimphonic", "Quit anyway"),
            Some(AfterSave::NewProject) => ("New project", "Continue anyway"),
            Some(_) => ("Open project", "Continue anyway"),
        };
        let message = (self.save.locks.diverged_notice())
            .map(|(text, _)| text)
            .unwrap_or_default();
        let Some(answer) = crate::ui::confirm_modal(ctx, title, &message, &[anyway, "Cancel"], 1)
        else {
            return;
        };
        if let Some(then) = self.dialogs.diverged_leave.take().filter(|_| answer == 0) {
            self.finish_leaving(ctx, then);
        }
    }

    /// The piece as the take-over's texts name it: "Drums (Sound)".
    pub(crate) fn piece_label(&self, piece: PieceName) -> String {
        let Some(name) = self.piece_own_name(piece) else {
            return piece.nameless().to_string();
        };
        match piece {
            PieceName::Sound(_) => format!("{name} (Sound)"),
            PieceName::Lane(_) => format!("{name} (Lane)"),
            PieceName::Clip(_) => format!("{name} (Clip)"),
            PieceName::Song | PieceName::Master => name,
        }
    }

    /// The question "Take over…" on a Status line asks (`Dialogs::take_over_question`): one
    /// confirmation, from whoever holds the piece (another installation of mine too).
    pub(crate) fn draw_take_over_question(&mut self, ctx: &egui::Context) {
        let Some(TakeOverQuestion {
            piece,
            all,
            message,
        }) = self.dialogs.take_over_question.clone()
        else {
            return;
        };
        let buttons: &[&str] = if all.is_empty() {
            &["Take over", "Cancel"]
        } else {
            &["Take over everything", "Take over only this", "Cancel"]
        };
        let cancel = buttons.len() - 1;
        let Some(answer) = crate::ui::confirm_modal(ctx, "Take over", &message, buttons, cancel)
        else {
            return;
        };
        self.dialogs.take_over_question = None;
        match (all.is_empty(), answer) {
            (false, 0) => self.take_over(&all),
            (false, 1) | (true, 0) => self.take_over(&[piece]),
            _ => {}
        }
        // The pinned notice the pill sat on went when it was clicked.
        self.show_diverged();
    }

    /// Opens the take-over question for `piece`. Whether its holder is still there is judged
    /// now, once (it reads files): a holder that is gone offers everything it holds.
    pub(crate) fn ask_take_over(&mut self, piece: PieceName) {
        let mut all = Vec::new();
        if let Some(dir) = self.lock_dir() {
            let (files, me, _) = self.read_locks(&dir);
            let holder = locks::holder(&piece.file(), me, &files);
            if let locks::Holder::Other(id) = holder {
                if !self.is_present(&dir, id) {
                    let held = |p: &PieceName| locks::holder(&p.file(), me, &files) == holder;
                    all = (self.save.locks.others.keys().copied().filter(held)).collect();
                }
            }
        }
        if all.len() < 2 {
            all.clear();
        }
        let what = self.piece_label(piece);
        let message = match self.save.locks.others.get(&piece).map(|h| &h.label) {
            Some(who) if !all.is_empty() => format!(
                "{who} does not seem to have the song open any more, and still holds {} parts \
                 of it, {what} among them. Take them over? {who} can then no longer change \
                 them, and your version counts. The version it replaces is kept under \
                 File > Versions….",
                all.len()
            ),
            Some(who) => format!(
                "{who} holds {what}. Take it over? {who} can then no longer change it, and \
                 your version counts. The version it replaces is kept under File > Versions…."
            ),
            None => format!("Take over {what}? Your version counts."),
        };
        self.dialogs.take_over_question = Some(TakeOverQuestion {
            piece,
            all,
            message,
        });
    }

    /// Takes `pieces` from whoever holds them, each one generation above the highest seen, in
    /// one write of my locks. The model is not touched: a piece counts as edited now and its
    /// files as unknown, so the next save sets aside what the holder wrote meanwhile and writes
    /// mine.
    pub(crate) fn take_over(&mut self, pieces: &[PieceName]) {
        let Some(dir) = self.lock_dir() else {
            return;
        };
        let (mut files, me, _) = self.read_locks(&dir);
        let tombstoned = |p: &PieceName| {
            let bytes = std::fs::read(dir.join(p.file()));
            bytes.is_ok_and(|bytes| crate::project::pieces::is_tombstone(&bytes))
        };
        let mut taken = Vec::new();
        for &piece in pieces {
            // A recording from a computer that is gone (a crash left the flag) does not hold.
            let recorder = locks::recorder(&piece.file(), me, &files);
            if let Some((_, file)) = recorder.filter(|(id, _)| self.is_present(&dir, *id)) {
                let who = locks::label_of(file, &self.save.presence.name);
                self.status.warn(format!(
                    "{who} is recording on this track: take it over when the recording stops"
                ));
                return;
            }
            // A track its holder deleted is two tombstones: both halves come, or the next open
            // skips the half track.
            let twin = match piece {
                PieceName::Sound(id) => Some(PieceName::Lane(id)),
                PieceName::Lane(id) => Some(PieceName::Sound(id)),
                _ => None,
            };
            for p in twin.into_iter().filter(tombstoned).chain([piece]) {
                if !taken.contains(&p) {
                    taken.push(p);
                }
            }
        }
        let holder = self
            .save
            .locks
            .others
            .get(&pieces[0])
            .map(|h| h.label.clone());
        for p in &taken {
            // The hash this window knows of the file: what it shows of the piece.
            let shown = self.save.autosave.written.hash_of(&dir.join(p.file()));
            locks::take_over(&mut files, me, &p.file(), shown);
        }
        if !self.store_locks(&dir, files, me, None) {
            return;
        }
        let text = match holder.filter(|_| pieces.len() > 1) {
            Some(who) => format!("You now hold {} parts that {who} held", pieces.len()),
            None => format!("You now hold {}", self.piece_label(pieces[0])),
        };
        let (now, save) = (self.ui_time, &mut self.save);
        for p in &taken {
            save.locks.diverged.remove(p);
            save.locks.touch(&p.file(), now);
        }
        for path in locks::piece_files(&dir, taken.into_iter()).keys() {
            save.autosave.written.forget(path);
        }
        crate::edit_history::note_edit();
        self.status.info(text);
    }

    /// After a save wrote the piece files `wrote` (or Revert copied them): puts their content
    /// into my lock file in one write (`write_locks`, `locks::record`). A write that fails is
    /// said and tried again by the frame's `write_locks`. After a Save As the move of the home
    /// (`sync_presence`) drops what it recorded: its pieces are named by the next save that
    /// writes them.
    pub(crate) fn record_content(&mut self, dir: &Path, wrote: BTreeSet<String>) {
        // Not a package, and not the folder a Save As left.
        if matches!(&self.save.home, ProjectHome::Saved(home) if home == dir) {
            self.save.locks.pending.extend(wrote);
            if let Some(dir) = self.lock_dir() {
                self.write_locks(&dir, &[]);
            }
        }
    }

    /// The song folder whose locks this window writes: only the writer of a saved song (a read-only
    /// window has not written its people file).
    fn lock_dir(&self) -> Option<PathBuf> {
        let ProjectHome::Saved(dir) = &self.save.home else {
            return None;
        };
        (self.save.presence.wrote_in.as_ref() == Some(dir)).then(|| dir.clone())
    }

    /// Gives back every held piece that has rested: saved since its last edit, no editor open
    /// on it for `REST_SECS`, and nothing recording. Silent; the model is not touched.
    /// `pair`: the poll's change pair; it counts only while the look holds it too.
    pub(crate) fn rest_pieces(&mut self, pair: ChangePair) {
        let now = self.ui_time;
        let Some(me) = (self.save.locks.file.held().next()).and(self.save.locks.me) else {
            return;
        };
        let Some(dir) = self.lock_dir() else {
            return;
        };
        let open: Vec<_> = (self.open_editor_windows().into_iter())
            .filter_map(|window| match window {
                EditorWindow::Bus(id) => Some(PieceName::Sound(id)),
                EditorWindow::Automation(id) => Some(self.clip_piece(ClipRef::Automation(id))),
                window => self.editor_piece(window),
            })
            .collect();
        let locks = &mut self.save.locks;
        for piece in open {
            if let Some(t) = locks.touched.get_mut(&piece.file()) {
                t.used = now;
            }
        }
        let busy = (self.recording && self.playing)
            || !self.takes.active_takes.is_empty()
            || self.takes.midi_take_running();
        // An export or a freeze keeps the look from running: what it would list is unknown.
        if busy || self.save.pieces.pair != Some(pair) {
            return;
        }
        // Unchanged since the last whole save: whatever a later look listed is on disk too.
        if self.save.saved_pair == Some(pair) {
            self.save.saved_at = now;
        }
        let (locks, saved) = (&self.save.locks, self.save.saved_at);
        let rested = |piece: &&str| locks.rests_at(piece, saved).is_some_and(|at| at <= now);
        let rested: Vec<String> = locks.file.held().filter(rested).map(String::from).collect();
        if let Err(e) = self.free_mine(&dir, me, &rested) {
            // Tried again after another rest period, not at every poll.
            (self.save.locks.touched.values_mut()).for_each(|t| t.used = now);
            let text = format!("Others cannot see what you are editing: {e}");
            self.status.warn(text);
        }
    }

    /// Frees the held pieces of mine among `pieces` (file names) in one write of my lock file.
    /// The model is not touched.
    fn free_mine(&mut self, dir: &Path, me: u64, pieces: &[String]) -> std::io::Result<()> {
        let mut mine = self.save.locks.file.clone();
        if locks::free(&mut mine, |held| pieces.iter().any(|p| p == held)) {
            locks::write(dir, me, &mine)?;
            self.save.folder.fence();
            self.save.locks.file = mine;
        }
        Ok(())
    }

    /// Gives `piece` of mine back (the People list's "Give back").
    pub(crate) fn give_back(&mut self, piece: PieceName) {
        let Some(dir) = self.lock_dir() else {
            return;
        };
        let me = self.save.locks.me();
        if let Err(e) = self.free_mine(&dir, me, &[piece.file()]) {
            let what = self.piece_label(piece);
            self.status.warn(format!("Could not give {what} back: {e}"));
        }
    }

    /// The pieces of the song as it stands: the ones a holder table is asked about.
    pub(crate) fn song_pieces(&self) -> Vec<PieceName> {
        let tracks =
            (self.tracks.iter()).flat_map(|t| [PieceName::Sound(t.id), PieceName::Lane(t.id)]);
        // A piece the session had and deleted may be another's by now: its tombstone asks.
        let gone = self.save.autosave.live.iter().copied();
        let clips = (self.midi_library.iter().map(|c| c.id))
            .chain(self.sample_library.iter().map(|c| c.id))
            .chain(self.automation_library.iter().map(|c| c.id))
            .map(PieceName::Clip);
        [PieceName::Song, PieceName::Master]
            .into_iter()
            .chain(tracks)
            .chain(clips)
            .chain(gone)
            .collect()
    }

    /// Reads `locks/` again for the table of what others hold (this window became the writer,
    /// or a decision needs the table fresh; its periodic read is the folder worker's, whose
    /// answer goes through `take_locks`).
    pub(crate) fn reread_others(&mut self) {
        let ProjectHome::Saved(dir) = &self.save.home else {
            return;
        };
        let mut warnings = LoadWarnings::default();
        let files = locks::read(dir, &mut self.save.locks.warned, &mut warnings);
        self.save.folder.fence();
        self.take_locks(files, self.ui_time);
        if let Some(text) = warnings.into_status_message("Lock files") {
            self.status.warn(text);
        }
    }

    /// Rebuilds the table of what others hold from `files`, read at `asked_at` by `reread_others`
    /// or the folder worker. Nothing is taken (my id is resolved, `me()`); my own file, read for
    /// the first time, is seeded as what I hold.
    pub(crate) fn take_locks(&mut self, mut files: BTreeMap<u64, LockFile>, asked_at: f64) {
        self.save.presence.last_poll = asked_at;
        let me = self.save.locks.me();
        // A copy of my file that is not my memory is written over by the next `write_locks`.
        let memory = &self.save.locks.file;
        self.save.locks.stale = !memory.pieces.is_empty() && files.get(&me) != Some(memory);
        // What another's entry beats (the lower id wins a tie) is no longer mine to write.
        locks::keep_memory(&mut files, me, &self.save.locks.file);
        locks::prune(&mut files, me);
        let pieces = self.song_pieces();
        let (now, save) = (self.ui_time, &mut self.save);
        // A crash left my file as held: its pieces rest as if saved now, while the song is as it
        // was opened. What changed since (a take recovered, an edit made while read-only) counts
        // once a save does.
        let mine = files.get(&me);
        if let Some(mine) = mine.filter(|_| save.locks.file.pieces.is_empty()) {
            let opened = Touched {
                edited: now,
                used: now,
            };
            save.saved_pair = save.kept_baseline();
            save.locks.file = mine.clone();
            let held = mine.held().map(|piece| (piece.to_string(), opened));
            save.locks.touched.extend(held);
        }
        if let Some(mine) = mine {
            save.locks
                .file
                .pieces
                .retain(|piece, _| mine.pieces.contains_key(piece));
        }
        save.locks.others = locks::held_by_others(&files, me, &save.presence.name, pieces);
        self.close_held_editors();
    }

    /// Before a save writes into the song's own folder: while I hold anything, `locks/` is read
    /// again when the last read is older than `POLL_SECS`, so a piece another has taken over
    /// is not written over.
    pub(crate) fn reread_before_save(&mut self) {
        let due =
            self.ui_time - self.save.presence.last_poll >= crate::project::presence::POLL_SECS;
        if due && self.lock_dir().is_some() && self.save.locks.file.held().next().is_some() {
            self.reread_others();
        }
    }

    /// After a save that wrote: the diverged pieces are the ones it skipped again plus the
    /// ones it skipped that an edit since the last whole save changed (playback alone changes
    /// a held Sound's bytes too).
    pub(crate) fn note_diverged(&mut self, skipped: &HashSet<PieceName>) {
        let saved = self.save.saved_at;
        let locks = &mut self.save.locks;
        locks.diverged.retain(|piece| skipped.contains(piece));
        let edited = |piece: &&PieceName| locks.listed_since(**piece, saved);
        let new: Vec<_> = skipped.iter().filter(edited).copied().collect();
        locks.diverged.extend(new);
        self.show_diverged();
    }

    /// The song folder is left or reopened: nothing stays unwritten.
    pub(crate) fn forget_diverged(&mut self) {
        self.save.locks.diverged.clear();
        self.show_diverged();
    }

    /// Pins the notice that changes are not saved while any piece is diverged.
    fn show_diverged(&mut self) {
        match self.save.locks.diverged_notice() {
            Some((text, first)) => {
                let action = StatusAction::TakeOver(first);
                self.status
                    .pin(DIVERGED_NOTICE, Severity::Warn, text, Some(action))
            }
            None => self.status.unpin(DIVERGED_NOTICE),
        }
    }

    /// The Status text of an edit of `piece` that another installation's lock refuses.
    pub(crate) fn edit_refusal(&self, piece: PieceName) -> Option<String> {
        self.save.locks.edit_refusal(piece)
    }

    /// Frees every piece this installation holds in the song folder `dir`, which is left.
    pub(crate) fn free_my_locks(&mut self, dir: &Path) {
        let locks = &mut self.save.locks;
        let memory = std::mem::take(&mut locks.file);
        locks.others.clear();
        locks.touched.clear();
        locks.untaken.clear();
        locks.pending.clear();
        self.forget_diverged();
        self.status.unpin(SET_ASIDE_NOTICE);
        let me = self.save.locks.me();
        // Unreadable files are warned about when a piece is taken, not at leaving.
        let mut files = locks::read(dir, &mut BTreeSet::new(), &mut LoadWarnings::default());
        let on_disk = files.get(&me).cloned();
        // My memory decides over an older copy on disk.
        locks::keep_memory(&mut files, me, &memory);
        let Some(mut mine) = files.remove(&me) else {
            return;
        };
        if !locks::free_all(&mut mine) && on_disk.as_ref() == Some(&mine) {
            return;
        }
        if let Err(e) = locks::write(dir, me, &mine) {
            self.status
                .warn(format!("Others cannot see what you are editing: {e}"));
        }
    }
}

impl crate::app_state::SaveState {
    /// Whether anybody else is in the song or holds something.
    pub(crate) fn others_here(&self) -> bool {
        !self.locks.others.is_empty() || !self.presence.people.is_empty()
    }

    /// The People pill's count: me and each other id that is there or holds a piece.
    pub(crate) fn people_count(&self) -> usize {
        let (people, holders) = (&self.presence.people, self.locks.others.values());
        let ids: BTreeSet<u64> = people
            .iter()
            .map(|p| p.id)
            .chain(holders.map(|h| h.id))
            .collect();
        1 + ids.iter().filter(|id| Some(**id) != self.locks.me).count()
    }

    /// Who holds `piece`, for a name tag: me, or another with the colour of the person in the
    /// song (`None` when they are not there); nobody for a free piece, and for every piece while
    /// I am alone in the song.
    pub(crate) fn holder_tag(&self, piece: PieceName) -> Option<locks::Tag<'_>> {
        if !self.others_here() {
            return None;
        }
        let (presence, locks) = (&self.presence, &self.locks);
        if locks.file.holds(&piece.file()) {
            let (name, hue) = (presence.name.as_str(), presence.hue);
            return Some(locks::Tag {
                name,
                hue,
                mine: true,
            });
        }
        let holding = locks.others.get(&piece)?;
        let person = presence.people.iter().find(|p| p.id == holding.id);
        let name = holding.label.as_str();
        Some(locks::Tag {
            name,
            hue: person.map(|p| p.hue),
            mine: false,
        })
    }
}
