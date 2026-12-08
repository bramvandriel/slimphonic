//! The open piano roll windows' state that is not their clip's: per window (by clip id) the
//! notes the mouse holds (a key-column key or a Listen press) and the editing mode.
//! Never saved, never undone.

use crate::audio::TrackHandle;
use crate::ui::widgets::EditTool;
use std::collections::HashMap;
use std::sync::Arc;

/// The tracks that got the note-ons, and the (pitch, velocity) pairs held there.
pub(crate) type NotesHeld = (Vec<Arc<TrackHandle>>, Vec<(u8, u8)>);

#[derive(Default)]
pub(crate) struct PianoRollWindows {
    /// The notes a held key-column key or Listen press sounds (pitch, velocity) and the tracks that got their note-ons
    /// (`app_clip_preview::step_held_set`).
    pub(crate) notes_held: HashMap<u64, NotesHeld>,
    /// Each window's mode; a window without an entry is in Edit, so a closed window's entry
    /// is dropped and it opens in Edit again.
    pub(crate) modes: HashMap<u64, EditTool>,
}
