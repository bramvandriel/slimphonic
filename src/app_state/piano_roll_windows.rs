//! The open piano roll windows' state that is not their clip's: per window (by clip id) the
//! key-column key the mouse holds, the notes a Listen press holds and the editing mode. Never saved, never undone.

use crate::audio::TrackHandle;
use crate::ui::widgets::EditTool;
use std::collections::HashMap;
use std::sync::Arc;

/// The tracks that got a Listen press's note-ons, and the (pitch, velocity) pairs held there.
pub(crate) type ListenedHeld = (Vec<Arc<TrackHandle>>, Vec<(u8, u8)>);

#[derive(Default)]
pub(crate) struct PianoRollWindows {
    /// The key-column key the mouse holds and the tracks that got its note-on, so the
    /// note-off reaches the same instruments (see `app_clip_preview::step_held_piano_key`).
    pub(crate) keys_held: HashMap<u64, (Vec<Arc<TrackHandle>>, u8)>,
    /// The notes a Listen press holds (pitch, velocity) and the tracks that got their note-ons
    /// (`app_clip_preview::step_held_set`).
    pub(crate) listened_held: HashMap<u64, ListenedHeld>,
    /// Each window's mode; a window without an entry is in Edit, so a closed window's entry
    /// is dropped and it opens in Edit again.
    pub(crate) modes: HashMap<u64, EditTool>,
}
