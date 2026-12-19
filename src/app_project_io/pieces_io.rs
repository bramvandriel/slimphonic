//! Save's half of the piece format (`project/pieces.rs`): every piece goes through
//! `SaveWriter::write_if_changed`, so a piece whose bytes are what the last save wrote is not
//! written again. A track or clip the session had and has since removed has its files turned
//! into tombstones; a piece on disk that never joined the song is left alone.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::SaveWriter;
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

const SET_ASIDE_NOTICE: &str = "set_aside";

impl crate::SlimphonicApp {
    /// Before the first write of a save: a file about to be written that changed under me (a sync
    /// folder, another computer) is kept first in one version of the folder, and its hash is
    /// learned so a retry makes no second one. A moved Sound or Master that no look listed since
    /// the last whole save is left alone (playback alone changes its bytes), as is any while
    /// others work in the song.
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
            let due = |path: &Path, bytes: &[u8]| {
                !w.unwritable.contains_key(path) && !autosave.written.unchanged(path, bytes)
            };
            // A clip and its `.mid` are one unit: either to be written checks both.
            let units: HashSet<PathBuf> = (writes.iter())
                .filter(|(path, bytes)| due(path, bytes))
                .map(|(path, _)| path.with_extension(""))
                .collect();
            for (path, bytes) in writes.iter() {
                if w.unwritable.contains_key(path) || !units.contains(&path.with_extension("")) {
                    continue;
                }
                let piece = PieceName::of_file(path.strip_prefix(dir).unwrap_or(path));
                let found = autosave.written.moved(path, bytes);
                let playback_only = piece
                    .filter(|piece| matches!(piece, PieceName::Sound(_) | PieceName::Master))
                    .filter(|piece| {
                        !pieces::is_tombstone(bytes)
                            && !locks.listed_since(*piece, saved)
                            && !locks.file.holds(&piece.file())
                    });
                if let (Some(piece), true) =
                    (playback_only, found.is_some() || !locks.others.is_empty())
                {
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
        // Without a readable `song.json` there is no version to make: the save writes.
        let named: HashSet<_> = moved.iter().filter_map(|(_, _, piece)| *piece).collect();
        if std::fs::File::open(dir.join(pieces::SONG_FILE)).is_ok() {
            // The version is written with the real autosave state in place (its pruning reads it).
            std::mem::swap(&mut self.save.autosave, &mut **w.autosave.borrow_mut());
            let made = self.write_version(crate::app_versions::VersionWhy::SetAside);
            std::mem::swap(&mut self.save.autosave, &mut **w.autosave.borrow_mut());
            made?;
            let what = match named.iter().next() {
                Some(piece) if named.len() == 1 => {
                    let what = crate::collab::locks::what(*piece);
                    format!("{}{}", what[..1].to_uppercase(), &what[1..])
                }
                _ => format!("{} pieces", named.len()),
            };
            let text = format!(
                "{what} changed outside this window; the other version is under File > Versions…"
            );
            self.status
                .pin(SET_ASIDE_NOTICE, Severity::Warn, text, None);
        }
        let mut autosave = w.autosave.borrow_mut();
        for (path, hash, _) in moved {
            if let Some(hash) = hash {
                autosave.written.learn(path, hash);
            }
        }
        Ok(())
    }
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
    };
    let writes = writer.piece_writes(dir, pieces, &HashMap::new())?;
    writer.write_pieces(dir, pieces, writes)
}
