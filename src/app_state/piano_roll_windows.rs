//! The open piano roll window's state that is not its clip's: the notes held there (a
//! key-column key or a Listen press) and the editing mode. Never saved, never undone.

use crate::audio::TrackHandle;
use crate::ui::widgets::EditTool;
use std::sync::Arc;

/// One per open editor: another clip's editor, or none, drops it, which releases what it
/// holds, so it opens in Edit.
pub(crate) struct PianoRollWindow {
    pub(crate) clip_id: u64,
    pub(crate) mode: EditTool,
    /// The tracks that got the note-ons.
    sounding: Vec<Arc<TrackHandle>>,
    /// The (pitch, velocity) pairs held on them.
    held: Vec<(u8, u8)>,
}

impl PianoRollWindow {
    pub(crate) fn new(clip_id: u64) -> Self {
        Self {
            clip_id,
            mode: Default::default(),
            sounding: Vec::new(),
            held: Vec::new(),
        }
    }

    /// Holds exactly `wanted` on `tracks`; what was held on other tracks is released first.
    pub(crate) fn hold(&mut self, tracks: &[Arc<TrackHandle>], wanted: Vec<(u8, u8)>) {
        let same = tracks.len() == self.sounding.len()
            && tracks
                .iter()
                .zip(&self.sounding)
                .all(|(a, b)| Arc::ptr_eq(a, b));
        if !same {
            self.release();
            self.sounding = tracks.to_vec();
        }
        let sounding = &self.sounding;
        crate::app_clip_preview::step_held_set(
            &mut self.held,
            wanted,
            |p, v| sounding.iter().for_each(|t| t.note_on(p, v)),
            |p| sounding.iter().for_each(|t| t.note_off(p)),
        );
    }

    fn release(&mut self) {
        for (p, _) in self.held.drain(..) {
            self.sounding.iter().for_each(|t| t.note_off(p));
        }
    }
}

impl Drop for PianoRollWindow {
    fn drop(&mut self) {
        self.release();
    }
}
