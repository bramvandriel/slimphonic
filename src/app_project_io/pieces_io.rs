//! Save's half of the piece format (`project/pieces.rs`): every piece goes through
//! `SaveWriter::write_if_changed`, so a piece whose bytes are what the last save wrote is not
//! written again. A track or clip the session had and has since removed has its files turned
//! into tombstones; a piece on disk that never joined the song is left alone.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::SaveWriter;
use crate::app_locks::SET_ASIDE_NOTICE;
use crate::app_state::Severity;
use crate::load_safety::LoadWarnings;
use crate::project::pieces::{self, PieceName, Pieces};

impl SaveWriter<'_> {
    /// The files of `pieces` a save writes: tombstones first, the Song last (as `encode_all`
    /// orders). `notes` is the SHA-256 of each MIDI clip's `.mid`, which that clip's manifest
    /// names.
    pub(super) fn piece_writes(
        &self,
        dir: &Path,
        pieces: &Pieces,
        notes: &HashMap<u64, String>,
    ) -> Result<Vec<(PathBuf, Vec<u8>)>, String> {
        let mut writes = self.tombstones(dir, &pieces::live_pieces(pieces));
        for (name, bytes) in pieces::encode_all(pieces, notes)? {
            writes.push((dir.join(name), bytes));
        }
        Ok(writes)
    }

    /// Writes `writes` (`piece_writes`, with the `.mid` files first) into `dir`.
    pub(super) fn write_pieces(
        &self,
        dir: &Path,
        pieces: &Pieces,
        writes: Vec<(PathBuf, Vec<u8>)>,
    ) -> Result<(), String> {
        std::fs::create_dir_all(dir.join("samples")).map_err(|e| e.to_string())?;
        let now = pieces::live_pieces(pieces);
        for (path, bytes) in writes {
            self.write_piece(&path, &bytes)?;
        }
        let mut autosave = self.autosave.borrow_mut();
        (autosave.live, autosave.order_keys) = (now, pieces::order_of(pieces));
        // A tombstone another's piece stopped is asked again by the next save.
        let skipped = self.skipped.borrow();
        let kept = (skipped.iter().copied())
            .filter(|piece| !matches!(piece, PieceName::Song | PieceName::Master));
        autosave.live.extend(kept);
        drop(autosave);
        self.write_machine(dir, pieces);
        Ok(())
    }

    /// This machine's half of the song, into its side file outside the song folder (and the record
    /// of which song the machine folder belongs to): a failure is a
    /// warning, since the song itself is saved. Without a state folder nothing is saved and the
    /// defaults come back.
    fn write_machine(&self, dir: &Path, pieces: &Pieces) {
        let id = pieces.song.project_id;
        let (Some(path), Some(record)) =
            (pieces::machine_file(dir, id), pieces::song_record(dir, id))
        else {
            return;
        };
        let written = pieces::encode_machine(&pieces.machine).and_then(|bytes| {
            self.write_outside_song(&record, dir.as_os_str().as_encoded_bytes())
                .and(self.write_outside_song(&path, &bytes))
                .map_err(|e| e.to_string())
        });
        if let Err(e) = written {
            crate::plugin_files::warn(format!("{}: not saved ({e})", path.display()));
        }
    }

    fn write_piece(&self, path: &Path, bytes: &[u8]) -> Result<(), String> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
        }
        self.write_if_changed(path, bytes)
            .map_err(|e| e.to_string())
    }

    /// The tombstone of every piece this session had and no longer has. Each is written once:
    /// its id is not in the session's set afterwards.
    fn tombstones(
        &self,
        dir: &Path,
        now: &HashSet<PieceName>,
    ) -> Vec<(std::path::PathBuf, Vec<u8>)> {
        let mut warnings = LoadWarnings::default();
        let gone: Vec<PieceName> = self
            .autosave
            .borrow()
            .live
            .iter()
            .filter(|name| !now.contains(name))
            .copied()
            .collect();
        let mut writes = Vec::new();
        for name in gone {
            let path = dir.join(name.file());
            let marked = pieces::read_piece(&path, &mut warnings)
                .and_then(|bytes| pieces::tombstone(&bytes));
            if let Some(bytes) = marked {
                writes.push((path, bytes));
            }
        }
        for warning in warnings.into_list() {
            crate::plugin_files::warn(warning);
        }
        writes
    }
}

impl crate::SlimphonicApp {
    /// Before the first write of a save: a file about to be written that changed under me is kept
    /// first in one version of the folder, its hash learned so a retry makes no second one. A
    /// Sound or Master no look listed since the last whole save is left alone when it moved, or
    /// while others work in the song (playback alone changes its bytes).
    pub(super) fn keep_moved(
        &mut self,
        dir: &Path,
        w: &SaveWriter,
        writes: &mut Vec<(PathBuf, Vec<u8>)>,
    ) -> Result<(), String> {
        let (locks, saved) = (&self.save.locks, self.save.saved_at);
        let (mut alone, mut moved) = (HashSet::new(), Vec::new());
        {
            let autosave = w.autosave.borrow();
            // The pieces it has and had (`live`: a tombstone writes too).
            let all = (self.song_pieces().into_iter()).chain(autosave.live.iter().copied());
            let files = crate::collab::locks::piece_files(dir, all);
            let tagged = (writes.iter())
                .filter_map(|(path, bytes)| Some((path, bytes, *files.get(path)?)))
                .filter(|(path, ..)| !w.unwritable.borrow().contains_key(*path));
            // A clip and its `.mid` are one unit: either to be written checks both.
            let due: HashSet<PieceName> = (tagged.clone())
                .filter(|(path, bytes, _)| !autosave.written.unchanged(path, bytes))
                .map(|(.., piece)| piece)
                .collect();
            for (path, bytes, piece) in tagged.filter(|(.., piece)| due.contains(piece)) {
                let found = autosave.written.moved(path, bytes);
                let playback_only = matches!(piece, PieceName::Sound(_) | PieceName::Master)
                    && !pieces::is_tombstone(bytes)
                    && !locks.listed_since(piece, saved)
                    && !locks.file.holds(&piece.file());
                if playback_only && (found.is_some() || !locks.others.is_empty()) {
                    w.skipped.borrow_mut().insert(piece);
                    alone.insert(path.clone());
                } else if let Some(hash) = found {
                    moved.push((path.clone(), hash, piece));
                }
            }
        }
        writes.retain(|(path, _)| !alone.contains(path));
        if moved.is_empty() {
            return Ok(());
        }
        if std::fs::read(dir.join(pieces::SONG_FILE)).is_ok() {
            // The writer's autosave state in place: the version resets its timer, its pruning
            // notes the state files it drops.
            std::mem::swap(&mut self.save.autosave, &mut **w.autosave.borrow_mut());
            let made = self.write_version(crate::app_versions::VersionWhy::SetAside);
            std::mem::swap(&mut self.save.autosave, &mut **w.autosave.borrow_mut());
            made?;
            let named: HashSet<PieceName> = moved.iter().map(|(.., piece)| *piece).collect();
            let what = match named.iter().next() {
                Some(piece) if named.len() == 1 => self.piece_name(*piece),
                _ => format!("{} pieces", named.len()),
            };
            // The file could not be read, so no version holds it.
            let text = if moved
                .iter()
                .all(|(_, hash, _)| *hash == pieces::Hash::UNREADABLE)
            {
                not_kept(&what)
            } else {
                format!(
                    "{what} changed outside this window; the other version is under File > Versions…"
                )
            };
            self.status.unpin(SET_ASIDE_NOTICE);
            self.status
                .pin(SET_ASIDE_NOTICE, Severity::Warn, text, None);
        } else {
            self.status.warn(not_kept("The song"));
        }
        for (path, hash, _) in moved {
            w.autosave.borrow_mut().written.learn(path, hash);
        }
        Ok(())
    }

    /// The track's or clip's own name, while it exists.
    pub(crate) fn piece_own_name(&self, piece: PieceName) -> Option<String> {
        let name = match piece {
            PieceName::Lane(id) | PieceName::Sound(id) => {
                (self.tracks.iter().find(|t| t.id == id)).map(|t| &t.name)
            }
            PieceName::Clip(id) => (self.midi_library.iter().map(|c| (c.id, &c.name)))
                .chain(self.sample_library.iter().map(|c| (c.id, &c.name)))
                .chain(self.automation_library.iter().map(|c| (c.id, &c.name)))
                .find(|(clip, _)| *clip == id)
                .map(|(_, name)| name),
            PieceName::Master | PieceName::Song => None,
        };
        name.cloned()
    }

    /// The name a notice gives a piece at the start of a sentence: its own, else the words for
    /// a piece without one ("The song", "A deleted track").
    pub(crate) fn piece_name(&self, piece: PieceName) -> String {
        self.piece_own_name(piece).unwrap_or_else(|| {
            let nameless = piece.nameless();
            nameless[..1].to_uppercase() + &nameless[1..]
        })
    }
}

fn not_kept(what: &str) -> String {
    format!("{what} on disk could not be read: no version of it was kept")
}

/// The song's pieces for the tests of `project`, written as a save would, through the same
/// writer, with the pieces already on disk as what the session had (so a removed track is
/// tombstoned).
#[cfg(test)]
pub(crate) fn write_song_for_tests(
    dir: &Path,
    pieces: &Pieces,
    durability: crate::platform::fs::Durability,
) -> Result<(), String> {
    let mut autosave = crate::app_state::AutosaveState::default();
    autosave.live = crate::project::read_song(dir)
        .map(|song| song.live)
        .unwrap_or_default();
    let writer = SaveWriter {
        dir: dir.to_path_buf(),
        autosave: std::cell::RefCell::new(&mut autosave),
        durability,
        tier: crate::app_state::SaveTier::Manual,
        gather: Default::default(),
        fresh_paths: Default::default(),
        state_failed: Default::default(),
        unwritable: Default::default(),
        skipped: Default::default(),
        watch_moved: false,
        wrote: Default::default(),
    };
    let writes = writer.piece_writes(dir, pieces, &HashMap::new())?;
    writer.write_pieces(dir, pieces, writes)
}
