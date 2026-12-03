//! Save's half of the piece format (`project/pieces.rs`): every piece goes through
//! `SaveWriter::write_if_changed`, so a piece whose bytes are what the last save wrote is not
//! written again, and a track or clip that is gone from the song has its files turned into
//! tombstones instead of being removed.

use std::path::Path;

use super::SaveWriter;
use crate::load_safety::LoadWarnings;
use crate::project::pieces::{self, PieceName, Pieces};

impl SaveWriter<'_> {
    /// Writes `pieces` into `dir`: tombstones first, the Song last (as `encode_all` orders).
    pub(super) fn write_pieces(&self, dir: &Path, pieces: &Pieces) -> Result<(), String> {
        for sub in ["samples", "plugins"] {
            std::fs::create_dir_all(dir.join(sub)).map_err(|e| e.to_string())?;
        }
        self.write_tombstones(dir, pieces)?;
        for (name, bytes) in pieces::encode_all(pieces)? {
            self.write_piece(&dir.join(name), &bytes)?;
        }
        Ok(())
    }

    fn write_piece(&self, path: &Path, bytes: &[u8]) -> Result<(), String> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
        }
        self.write_if_changed(path, bytes)
            .map_err(|e| e.to_string())
    }

    /// Every piece file on disk whose track or clip is no longer in the song becomes a
    /// tombstone, so a copy of the folder that still holds the old file cannot bring it back.
    fn write_tombstones(&self, dir: &Path, pieces: &Pieces) -> Result<(), String> {
        let mut warnings = LoadWarnings::default();
        let tempo_clips = pieces.song.tempo_clips.iter().map(|c| c.id());
        let clips: Vec<u64> = pieces
            .clips
            .iter()
            .map(|c| c.id())
            .chain(tempo_clips)
            .collect();
        for name in pieces::piece_names(dir, &mut warnings) {
            let gone = match name {
                PieceName::Sound(id) => !pieces.sounds.iter().any(|s| s.id == id),
                PieceName::Lane(id) => !pieces.lanes.iter().any(|l| l.id == id),
                PieceName::Clip(id) => !clips.contains(&id),
                _ => false,
            };
            if !gone {
                continue;
            }
            let path = dir.join(name.file());
            let marked = pieces::read_piece(&path, &mut warnings)
                .and_then(|bytes| pieces::tombstone(&bytes));
            if let Some(bytes) = marked {
                self.write_piece(&path, &bytes)?;
            }
        }
        for warning in warnings.into_list() {
            crate::plugin_files::warn(warning);
        }
        Ok(())
    }
}
