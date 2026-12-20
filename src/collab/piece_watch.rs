//! Which pieces of the song changed: what the piece watch (`app_pieces_watch.rs`) remembers of
//! its last look, and the comparison with the next. Memory only; nothing is read from disk.

use crate::app_state::ChangePair;
use std::collections::HashMap;

/// A piece's hash at a look.
pub(crate) type PieceHash = [u8; 32];

#[derive(Default)]
pub(crate) struct PieceWatch {
    /// Each piece file's name (as `encode_all` names it) and what it stood for at the last look.
    pub(crate) seen: HashMap<String, PieceHash>,
    /// Per MIDI clip: the `expansion_key` its `.mid` was last encoded at, and that file's hash.
    pub(crate) mids: HashMap<u64, (u64, String)>,
    /// The change pair at the last look; `None` until the first look after a reset.
    pub(crate) pair: Option<ChangePair>,
    /// The pieces the last look found changed, sorted: replaced by every look, and taken out
    /// by the lock unit where it takes (`take_listed_pieces`).
    pub(crate) changed: Vec<String>,
    /// A step was retracted after a look: the next look runs whatever the pair says.
    pub(crate) force_next: bool,
    /// How many looks have run (a test counts the looks of a save).
    pub(crate) looks: u32,
}

impl PieceWatch {
    /// Sets `changed` to the names whose hash differs from the last look's, is new or is gone,
    /// and keeps `built` as what was seen.
    pub(crate) fn compare(&mut self, built: Vec<(String, PieceHash)>) {
        let built: HashMap<String, PieceHash> = built.into_iter().collect();
        let differs = |(name, hash): (&String, &PieceHash)| self.seen.get(name) != Some(hash);
        let gone = self.seen.keys().filter(|name| !built.contains_key(*name));
        self.changed = built
            .iter()
            .filter(|entry| differs(*entry))
            .map(|(name, _)| name)
            .chain(gone)
            .cloned()
            .collect();
        self.changed.sort();
        self.seen = built;
    }

    /// Whether a look has seen an edit revision beyond `revision`: a step taken back to
    /// `revision` must not let a later edit reuse the number.
    pub(crate) fn looked_past(&self, revision: u64) -> bool {
        self.pair.is_some_and(|(seen, _)| seen > revision)
    }
}
