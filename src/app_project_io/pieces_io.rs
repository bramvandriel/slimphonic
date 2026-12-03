//! Save's half of the piece format (`project/pieces.rs`): every piece goes through
//! `SaveWriter::write_if_changed`, so a piece whose bytes are what the last save wrote is not
//! written again. A track or clip the session had and has since removed has its files turned
//! into tombstones; a piece on disk that never joined the song is left alone. A `saving`
//! marker stands in the folder while the pieces are written.

use std::collections::HashSet;
use std::path::Path;

use super::SaveWriter;
use crate::load_safety::LoadWarnings;
use crate::project::pieces::{self, PieceName, Pieces, SAVING_MARKER};

impl SaveWriter<'_> {
    /// Writes `pieces` into `dir`: tombstones first, the Song last (as `encode_all` orders).
    /// The marker goes down before the first write and comes off after the Song.
    pub(super) fn write_pieces(&self, dir: &Path, pieces: &Pieces) -> Result<(), String> {
        for sub in ["samples", "plugins"] {
            std::fs::create_dir_all(dir.join(sub)).map_err(|e| e.to_string())?;
        }
        let now = pieces::live_pieces(pieces);
        let mut writes = self.tombstones(dir, &now);
        for (name, bytes) in pieces::encode_all(pieces)? {
            writes.push((dir.join(name), bytes));
        }
        let marker = dir.join(SAVING_MARKER);
        let mut marked = false;
        for (path, bytes) in writes {
            if !marked && !self.is_written(&path, &bytes) {
                crate::platform::fs::write_atomic(&marker, b"saving", self.durability)
                    .map_err(|e| e.to_string())?;
                marked = true;
            }
            self.write_piece(&path, &bytes)?;
        }
        // Absent when nothing was written, or left by a torn save this one repaired.
        let _ = std::fs::remove_file(&marker);
        self.autosave.borrow_mut().live = now;
        Ok(())
    }

    fn is_written(&self, path: &Path, bytes: &[u8]) -> bool {
        self.autosave.borrow().written.unchanged(path, bytes)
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
        autosave: std::cell::RefCell::new(&mut autosave),
        durability,
        tier: crate::app_state::SaveTier::Manual,
        gather: Default::default(),
        fresh_paths: Default::default(),
    };
    writer.write_pieces(dir, pieces)?;
    std::fs::create_dir_all(dir.join("midi")).map_err(|e| e.to_string())
}
