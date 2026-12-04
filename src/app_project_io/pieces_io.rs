//! Save's half of the piece format (`project/pieces.rs`): every piece goes through
//! `SaveWriter::write_if_changed`, so a piece whose bytes are what the last save wrote is not
//! written again. A track or clip the session had and has since removed has its files turned
//! into tombstones; a piece on disk that never joined the song is left alone. A `saving`
//! marker stands in the folder while the pieces are written.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use super::SaveWriter;
use crate::load_safety::LoadWarnings;
use crate::project::{
    self,
    pieces::{self, PieceName, Pieces, SAVING_MARKER},
};

impl SaveWriter<'_> {
    /// Writes `pieces` into `dir`: tombstones first, the Song last (as `encode_all` orders).
    /// The marker goes down before the first write of the save (`mark_saving`) and comes off
    /// after the Song. `notes` is
    /// the SHA-256 of each MIDI clip's `.mid`, which that clip's manifest names.
    pub(super) fn write_pieces(
        &self,
        dir: &Path,
        pieces: &Pieces,
        notes: &HashMap<u64, String>,
    ) -> Result<(), String> {
        std::fs::create_dir_all(dir.join("samples")).map_err(|e| e.to_string())?;
        let now = pieces::live_pieces(pieces);
        let mut writes = self.tombstones(dir, &now);
        for (name, bytes) in pieces::encode_all(pieces, notes)? {
            writes.push((dir.join(name), bytes));
        }
        for (path, bytes) in writes {
            self.write_piece(&path, &bytes)?;
        }
        // Absent when nothing was written, or left by a torn save this one repaired.
        let _ = std::fs::remove_file(dir.join(SAVING_MARKER));
        let session: HashSet<u64> = now
            .iter()
            .filter_map(|name| match name {
                PieceName::Sound(id) => Some(*id),
                _ => None,
            })
            .collect();
        let removed = self.removed_tracks(&session);
        self.autosave.borrow_mut().live = now;
        self.write_machine(dir, pieces, &removed);
        Ok(())
    }

    /// The tracks the session had on disk and no longer holds (`session` is every track it has).
    pub(super) fn removed_tracks(&self, session: &HashSet<u64>) -> HashSet<u64> {
        self.autosave
            .borrow()
            .live
            .iter()
            .filter_map(|name| match name {
                PieceName::Sound(id) if !session.contains(id) => Some(*id),
                _ => None,
            })
            .collect()
    }

    /// This machine's half of the song, into its side file outside the song folder: no marker,
    /// and a failure is a warning, since the song itself is saved. Without a state folder
    /// nothing is saved and the defaults come back. A track the session did not load (its piece
    /// was damaged or had not arrived) keeps the entry it had; one in `removed` loses it.
    fn write_machine(&self, dir: &Path, pieces: &Pieces, removed: &HashSet<u64>) {
        let Some(path) = pieces::machine_file(dir, pieces.song.project_id) else {
            return;
        };
        let session = pieces.machine.tracks.iter().map(|t| t.id).collect();
        let kept = pieces::unloaded_machine_tracks(dir, pieces.song.project_id, &session, removed);
        let written = pieces::encode_machine(&pieces.machine, &kept).and_then(|bytes| {
            self.write_outside_song(&path, &bytes)
                .map_err(|e| e.to_string())
        });
        if let Err(e) = written {
            crate::plugin_files::warn(format!("{}: not saved ({e})", path.display()));
        }
    }

    /// Removes the state files no live piece names, from the folders of the Master and of every
    /// live track: a replaced plugin's or a changed state's old file. Only files shaped like
    /// the ones the save writes, and no other piece's folder.
    pub(super) fn remove_unused_state(&self, pieces: &Pieces) -> usize {
        pieces::state_manifests(pieces)
            .iter()
            .map(|(folder, named)| {
                project::remove_unused_state_files(&self.dir.join(folder), named)
            })
            .sum()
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

/// `project::write` for the tests: the song's pieces written as a save would, through the same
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
        marked: Default::default(),
    };
    writer.write_pieces(dir, pieces, &HashMap::new())
}
