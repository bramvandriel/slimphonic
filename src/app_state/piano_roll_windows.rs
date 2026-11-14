//! The open piano roll windows' state that is not their clip's: per window (by clip id) the
//! key-column key the mouse holds and the editing mode. Never saved, never undone.

use crate::audio::TrackHandle;
use crate::piano_roll::PianoRollMode;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct PianoRollWindows {
    /// The key-column key the mouse holds and the tracks that got its note-on, so the
    /// note-off reaches the same instruments (see `app_clip_preview::step_held_piano_key`).
    pub(crate) keys_held: HashMap<u64, (Vec<Arc<TrackHandle>>, u8)>,
    /// Each window's mode; a window without an entry is in Edit, so a closed window's entry
    /// is dropped and it opens in Edit again.
    pub(crate) modes: HashMap<u64, PianoRollMode>,
}
