//! Locks in the app: the first edit of a piece of a saved song writes it into this
//! installation's lock file as held, before the piece is saved (`collab/locks.rs` holds the
//! rule); leaving the song frees everything. Nothing here refuses or undoes an edit yet: a
//! piece another person holds is left alone, still saved (refusal and the keep-before-write
//! come with the lock gates of stage C).
//!
//! Accepted: the look can be about 1.25 s late while the app idles, so can the lock; a damaged
//! `settings.json`, or two first launches at the same moment, can leave one orphaned lock file
//! whose pieces read held until a take-over, and leaving an app that never took frees nothing
//! then; two windows of one installation forced writable by "Open anyway" share one lock file
//! and the one that leaves first frees both; an edit in the first 0.25 s after a read-only open
//! is part of the baseline; a hostile free entry at the generation cap ties with a capped take.

use crate::app_state::ProjectHome;
use crate::collab::locks;
use crate::load_safety::LoadWarnings;
use crate::SlimphonicApp;
use std::collections::BTreeSet;
use std::path::Path;

impl SlimphonicApp {
    /// Takes every piece the last look listed whose holder is nobody. Only the writer of a
    /// saved song takes: not an unsaved song, not a package, not a read-only window.
    pub(crate) fn take_listed_pieces(&mut self) {
        let save = &mut self.save;
        let ProjectHome::Saved(dir) = &save.home else {
            return;
        };
        // A read-only window has not written its people file.
        if save.presence.wrote_in.as_ref() != Some(dir) {
            return;
        }
        // Taken out: a look that did not run leaves no list to go through again.
        let changed = std::mem::take(&mut save.pieces.changed);
        let locks = &mut save.locks;
        if changed.iter().all(|piece| locks.file.holds(piece)) {
            return;
        }
        let me = locks.me();
        let mut warnings = LoadWarnings::default();
        // No cap on the number of files: a cap could hide a live person's file behind junk.
        let mut files = locks::read(dir, &mut locks.warned, &mut warnings);
        let on_disk = files.get(&me).cloned();
        locks::prune(&mut files, me);
        for piece in &changed {
            locks::take(&mut files, me, piece);
        }
        let mut mine = files.remove(&me).unwrap_or_default();
        mine.host = save.presence.host.clone();
        // Only a file that is on disk replaces the cache, so a failed write is tried again by
        // the piece's next listing; another holder's piece, edited on, writes nothing.
        let written = if on_disk.as_ref() == Some(&mine) {
            Ok(())
        } else {
            locks::write(dir, me, &mine)
        };
        match written {
            Ok(()) => locks.file = mine,
            Err(e) => self
                .status
                .warn(format!("Others cannot see what you are editing: {e}")),
        }
        if let Some(text) = warnings.into_status_message("Lock files") {
            self.status.warn(text);
        }
    }

    /// Frees every piece this installation holds in the song folder `dir`, which is left.
    pub(crate) fn free_my_locks(&mut self, dir: &Path) {
        let locks = &mut self.save.locks;
        locks.file = Default::default();
        let Some(me) = locks.me.or_else(crate::settings::load_collaborator_id) else {
            return;
        };
        // Unreadable files are warned about when a piece is taken, not at leaving.
        let mut files = locks::read(dir, &mut BTreeSet::new(), &mut LoadWarnings::default());
        let Some(mut mine) = files.remove(&me) else {
            return;
        };
        if !locks::free_all(&mut mine) {
            return;
        }
        if let Err(e) = locks::write(dir, me, &mine) {
            self.status
                .warn(format!("Others cannot see what you are editing: {e}"));
        }
    }
}
