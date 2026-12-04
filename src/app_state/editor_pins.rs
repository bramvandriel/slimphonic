//! Which editor windows the user pinned: the app does not close them for another editor,
//! Escape or a clip editor opening. Runtime only, never saved or undone.

use crate::editor_window::EditorWindow;
use std::collections::HashSet;

#[derive(Default)]
pub(crate) struct EditorPins {
    pinned: HashSet<EditorWindow>,
    /// Pinned windows an Export or Freeze hid; shown again, pinned, when the run ends.
    parked: Vec<EditorWindow>,
}

impl EditorPins {
    pub(crate) fn is_pinned(&self, window: EditorWindow) -> bool {
        self.pinned.contains(&window)
    }

    pub(crate) fn any(&self) -> bool {
        !self.pinned.is_empty()
    }

    pub(crate) fn set(&mut self, window: EditorWindow, on: bool) {
        if on {
            self.pinned.insert(window);
        } else {
            self.pinned.remove(&window);
        }
    }

    /// Forgets every pin (a project ends); parked ones too.
    pub(crate) fn clear(&mut self) {
        self.pinned.clear();
        self.parked.clear();
    }

    /// Moves every pin to the parked list, so the windows can close for a render.
    pub(crate) fn park(&mut self) {
        self.parked.extend(self.pinned.drain());
    }

    /// The parked windows, emptied.
    pub(crate) fn take_parked(&mut self) -> Vec<EditorWindow> {
        std::mem::take(&mut self.parked)
    }

    /// Drops the pins of windows that are no longer open.
    pub(crate) fn retain_open(&mut self, open: impl Fn(EditorWindow) -> bool) {
        self.pinned.retain(|w| open(*w));
    }
}
