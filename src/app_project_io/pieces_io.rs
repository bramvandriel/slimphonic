//! Save's half of the piece format (`project/pieces.rs`): every piece goes through
//! `SaveWriter::write_if_changed`, so a piece whose bytes are what the last save wrote is not
//! written again. A track or clip the session had and has since removed has its files turned
//! into tombstones; a piece on disk that never joined the song is left alone.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use super::SaveWriter;
use crate::load_safety::LoadWarnings;
use crate::project::pieces::{self, PieceName, Pieces};

impl SaveWriter<'_> {
    /// Writes `pieces` into `dir`: tombstones first, the Song last (as `encode_all` orders).
    /// `notes` is the SHA-256 of each MIDI clip's `.mid`, which that clip's manifest names.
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
    };
    writer.write_pieces(dir, pieces, &HashMap::new())
}
