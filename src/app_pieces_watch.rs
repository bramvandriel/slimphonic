//! The piece watch: every 0.25 s poll that finds the song changed builds every piece the way a
//! save would (nothing written, no plugin asked) and compares each piece's hash with the last
//! look's, so the app knows which pieces (Song, Master, a track's Sound and Lane, a library
//! Clip) an edit touched (`collab/piece_watch.rs` holds the result). The look rides the poll's
//! frames and requests none: after an edit made while the app idles it can come up to about a
//! second late. It reads live values as the save does and writes no file.

use crate::app_state::StatePaths;
use crate::project::pieces::{encode_all, sound_file, MASTER_FILE};
use crate::SlimphonicApp;
use sha2::{Digest, Sha256};
use std::collections::HashMap;

impl SlimphonicApp {
    /// Looks at the song if it is watched (a saved or packed home, no render running; a
    /// read-only window only for its baseline) and its change pair moved since the last look
    /// (`force`: look anyway). The first look after a reset is the baseline: it lists nothing.
    pub(crate) fn look_at_pieces(&mut self, force: bool) {
        let Some(dir) = self.save.home.saved().map(std::path::Path::to_path_buf) else {
            return;
        };
        // A read-only window takes the baseline look and no other, so what it edits meanwhile
        // is listed by the first look after it becomes the writer.
        let blocked = self.save.read_only.is_some() && self.save.pieces.pair.is_some();
        if blocked || self.export_running() || self.freeze.is_running() {
            return;
        }
        let force = force || std::mem::take(&mut self.save.pieces.force_next);
        let pair = self.change_pair();
        let watch = &self.save.pieces;
        if !force && watch.pair == Some(pair) {
            return;
        }
        let baseline = watch.pair.is_none();
        let built = self.build_all_pieces(
            &dir,
            &StatePaths::new(),
            &self.save.autosave.order_keys,
            Some(&watch.mids),
        );
        let Ok(files) = encode_all(&built.pieces, &built.notes) else {
            return;
        };
        // A plugin that marks its state changed is a change of its Sound or the Master, though
        // its bytes (the parameter values) are the same.
        let epochs = self.dirty_epochs();
        let hashed = files
            .into_iter()
            .map(|(name, bytes)| {
                let mut hash = Sha256::new();
                hash.update(&bytes);
                for epoch in epochs.get(&name).into_iter().flatten() {
                    hash.update(epoch.to_le_bytes());
                }
                (name, hash.finalize().into())
            })
            .collect();
        let watch = &mut self.save.pieces;
        watch.compare(hashed);
        if baseline {
            watch.changed.clear();
        }
        watch.mids = (built.notes.into_iter())
            .map(|(id, hash)| (id, (built.expansion[&id], hash)))
            .collect();
        watch.pair = Some(pair);
        #[cfg(test)]
        crate::app_state::LOOKS.with(|n| n.set(n.get() + 1));
    }

    /// A look, then the lock of every piece it listed (`app_locks.rs`).
    pub(crate) fn watch_pieces(&mut self, force: bool) {
        self.look_at_pieces(force);
        self.take_listed_pieces();
    }

    /// A look that lists nothing new: the song's bytes moved with no edit (a save copied
    /// outside media in), so the pieces it rewrote are the baseline now. It takes no lock: the
    /// edit that brought the outside file in took its piece already.
    pub(crate) fn rebaseline_pieces(&mut self) {
        let listed = std::mem::take(&mut self.save.pieces.changed);
        self.look_at_pieces(true);
        self.save.pieces.changed = listed;
    }

    /// The dirty epochs of each Sound's and the Master's plugins, by piece file name.
    fn dirty_epochs(&self) -> HashMap<String, Vec<u64>> {
        let mut epochs = HashMap::new();
        for track in &self.tracks {
            let mut of_track = vec![track.track.instrument_state_dirty_epoch()];
            for chain in track.track.effect_chains() {
                of_track.extend(
                    chain
                        .snapshot()
                        .iter()
                        .map(|s| s.readouts.state_dirty_epoch()),
                );
            }
            epochs.insert(sound_file(track.id), of_track);
        }
        if let Some(audio) = &self.audio {
            let slots = audio.master_effects.snapshot();
            let master = slots.iter().map(|s| s.readouts.state_dirty_epoch());
            epochs.insert(MASTER_FILE.to_string(), master.collect());
        }
        epochs
    }
}
