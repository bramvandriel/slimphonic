//! A per-editor undo/redo history over whole-state snapshots, shared by
//! the piano roll (notes plus selection) and the automation clip editor
//! (the point list). Distinct from the app-level `app_undo.rs`, which
//! snapshots the whole session: each editor window keeps its own short
//! history of its own clip, driven by its toolbar's ↶/↷ buttons and
//! Ctrl+Z / Ctrl+Y while that window has the keyboard. Plugin editor
//! windows use it too, over their parameter values (`param_undo.rs`).

/// Which way an editor's undo/redo buttons or keys asked to step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UndoStep {
    Undo,
    Redo,
}

/// Snapshots kept per history; older ones fall off the front.
const MAX_DEPTH: usize = 50;

#[derive(Clone, Debug, Default)]
pub(crate) struct EditHistory<T: Clone> {
    undo: Vec<T>,
    redo: Vec<T>,
}

impl<T: Clone> EditHistory<T> {
    pub(crate) fn new() -> Self {
        Self {
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }

    /// Records the state *before* an edit; any redo history is now stale.
    pub(crate) fn push(&mut self, before: T) {
        self.undo.push(before);
        if self.undo.len() > MAX_DEPTH {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    pub(crate) fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub(crate) fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// The entry `undo` would return next, without taking it: for an
    /// entry that only covers part of the state, to read that same part
    /// of the current state as `undo`'s `current`.
    pub(crate) fn peek_undo(&self) -> Option<&T> {
        self.undo.last()
    }

    /// The entry `redo` would return next; the mirror of `peek_undo`.
    pub(crate) fn peek_redo(&self) -> Option<&T> {
        self.redo.last()
    }

    /// Steps back: `current` goes onto the redo stack and the state to
    /// restore comes back, or `None` with nothing to undo.
    pub(crate) fn undo(&mut self, current: T) -> Option<T> {
        let previous = self.undo.pop()?;
        self.redo.push(current);
        Some(previous)
    }

    /// Steps forward again; the mirror of `undo`.
    pub(crate) fn redo(&mut self, current: T) -> Option<T> {
        let next = self.redo.pop()?;
        self.undo.push(current);
        Some(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_and_redo_walk_the_snapshots_and_an_edit_clears_redo() {
        let mut h: EditHistory<i32> = EditHistory::new();
        assert!(!h.can_undo() && !h.can_redo());
        h.push(1);
        h.push(2);
        assert_eq!(h.undo(3), Some(2));
        assert_eq!(h.undo(2), Some(1));
        assert_eq!(h.undo(1), None, "nothing older to go back to");
        assert_eq!(h.redo(1), Some(2));
        h.push(2);
        assert!(!h.can_redo(), "a fresh edit drops the redo branch");
        assert_eq!(h.undo(9), Some(2));
    }

    #[test]
    fn depth_is_capped_from_the_oldest_end() {
        let mut h: EditHistory<usize> = EditHistory::new();
        for i in 0..(MAX_DEPTH + 10) {
            h.push(i);
        }
        assert_eq!(h.undo(0), Some(MAX_DEPTH + 9));
        let mut oldest = None;
        while let Some(v) = h.undo(0) {
            oldest = Some(v);
        }
        assert_eq!(oldest, Some(10), "the first ten fell off the front");
    }
}
