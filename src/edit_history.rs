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

/// `Instant`: a click, a menu action, a preset load: one undo entry. `Begin`: the
/// press edge of a drag (knob, drag-paint): one undo entry opens. `Continue`: a
/// later frame of that drag: folds into the open entry, pushes nothing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum GestureEdge {
    Instant,
    Begin,
    Continue,
}

/// A generator editor's copy of the state it edits this frame, and the edge of the one undo
/// step the frame's changes make: a change that alters nothing is no edit, and the frame's
/// edits fold into one that opens a step if any of them did (`Continue` yields to what opened).
/// Reads go through `Deref`; writes only through `change`, so none escapes the fold.
pub(crate) struct WorkingCopy<T> {
    value: T,
    edge: Option<GestureEdge>,
}

impl<T: Clone + PartialEq> WorkingCopy<T> {
    pub(crate) fn new(value: T) -> Self {
        Self { value, edge: None }
    }

    pub(crate) fn change(&mut self, edge: GestureEdge, change: impl FnOnce(&mut T)) {
        let before = self.value.clone();
        change(&mut self.value);
        if self.value == before {
            return;
        }
        self.edge = Some(match self.edge {
            Some(GestureEdge::Continue) | None => edge,
            Some(opened) => opened,
        });
    }

    /// The state and the edge of the frame's one edit, if it made any.
    pub(crate) fn take(self) -> Option<(T, GestureEdge)> {
        self.edge.map(|edge| (self.value, edge))
    }

    /// The edge of the frame's one edit; `None` while nothing changed.
    pub(crate) fn edge(&self) -> Option<GestureEdge> {
        self.edge
    }
}

impl<T> std::ops::Deref for WorkingCopy<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.value
    }
}

/// The two histories a plugin window's edits go to: the window's own parameter undo (its
/// knobs and pills) and app undo (a Groovebox's pattern, a Sampler's slice table).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum UndoLane {
    Params,
    App,
}

/// The order of a window's edits across both histories, so its Ctrl+Z undoes the newest
/// edit, a knob or an app step, and Ctrl+Y redoes in the same order.
#[derive(Clone, Default, Debug)]
pub(crate) struct UndoLanes {
    undo: Vec<UndoLane>,
    redo: Vec<UndoLane>,
}

/// As deep as app undo.
const MAX_LANES: usize = 50;

impl UndoLanes {
    /// A new edit in `lane`: nothing is left to redo.
    pub(crate) fn record(&mut self, lane: UndoLane) {
        self.undo.push(lane);
        if self.undo.len() > MAX_LANES {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    /// An app step of this window was undone or redone elsewhere (the main window): its newest
    /// app entry moves over for the opposite step.
    pub(crate) fn follow_app_step(&mut self, step: UndoStep) {
        let (from, to) = match step {
            UndoStep::Undo => (&mut self.undo, &mut self.redo),
            UndoStep::Redo => (&mut self.redo, &mut self.undo),
        };
        if let Some(i) = from.iter().rposition(|l| *l == UndoLane::App) {
            to.push(from.remove(i));
        }
    }

    pub(crate) fn can(&self, step: UndoStep) -> bool {
        match step {
            UndoStep::Undo => !self.undo.is_empty(),
            UndoStep::Redo => !self.redo.is_empty(),
        }
    }

    /// The history `step` acts on, moved over for the opposite step.
    pub(crate) fn take(&mut self, step: UndoStep) -> Option<UndoLane> {
        let (from, to) = match step {
            UndoStep::Undo => (&mut self.undo, &mut self.redo),
            UndoStep::Redo => (&mut self.redo, &mut self.undo),
        };
        let lane = from.pop()?;
        to.push(lane);
        Some(lane)
    }
}

/// A window's undo or redo `step`, whichever button or key asked: the newest edit of the two
/// histories is undone, a knob through the window's parameter undo (done here), an app step
/// by app undo (the step returned, for `SlimphonicApp::step_window_app_undo`). `lanes` is
/// `None` for a window whose edits are all parameters: its parameter undo alone.
pub(crate) fn take_window_step(
    step: UndoStep,
    lanes: Option<&mut UndoLanes>,
    param_undo: &mut crate::param_undo::ParamUndo,
    controls: &[crate::effects::EffectControl],
    state: &dyn crate::param_undo::StateAccess,
) -> Option<UndoStep> {
    if lanes.and_then(|lanes| lanes.take(step)) == Some(UndoLane::App) {
        return Some(step);
    }
    param_undo.step(step, controls, Some(state));
    None
}

thread_local! {
    /// Counts every undo step made, undone or redone on the GUI thread, by any history
    /// (the app's, a piano roll's, a plugin window's). A thread-local so no history needs a
    /// handle and `EditHistory` stays `Clone + Default`; "unsaved" compares it with its value
    /// at the last save.
    static REVISION: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// How many of those counts were saved view settings (`note_view_change`).
    static VIEW_CHANGES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Records that an undoable edit happened (or was undone or redone).
pub(crate) fn note_edit() {
    REVISION.with(|r| r.set(r.get() + 1));
}

/// Records a saved view setting that changed (a piano roll's tab): the project needs a save, but
/// nothing a frozen track's audio depends on changed (`edit_revision_of_content`).
pub(crate) fn note_view_change() {
    note_edit();
    VIEW_CHANGES.with(|v| v.set(v.get() + 1));
}

/// The edit counter without the view settings: what the freeze's change key reads.
pub(crate) fn edit_revision_of_content() -> u64 {
    edit_revision().wrapping_sub(VIEW_CHANGES.with(|v| v.get()))
}

/// The edit counter now.
pub(crate) fn edit_revision() -> u64 {
    REVISION.with(|r| r.get())
}

/// Puts the counter back to `revision` exactly, for steps taken back as if never made
/// (`SlimphonicApp::retract_revision`).
pub(crate) fn wind_back(revision: u64) {
    REVISION.with(|r| r.set(revision));
}

/// Snapshots kept per history; older ones fall off the front.
const MAX_DEPTH: usize = 50;

#[cfg_attr(not(test), derive(Clone))]
#[derive(Debug, Default)]
pub(crate) struct EditHistory<T: Clone> {
    undo: Vec<T>,
    redo: Vec<T>,
}

// Histories cloned on this thread, for the checkpoint cost test.
#[cfg(test)]
thread_local!(pub(crate) static CLONES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) });

#[cfg(test)]
impl<T: Clone> Clone for EditHistory<T> {
    fn clone(&self) -> Self {
        CLONES.with(|c| c.set(c.get() + 1));
        Self {
            undo: self.undo.clone(),
            redo: self.redo.clone(),
        }
    }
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
        note_edit();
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

    /// The newest undo entry, to fold a late arrival of the same gesture into it.
    pub(crate) fn last_mut(&mut self) -> Option<&mut T> {
        self.undo.last_mut()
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
        note_edit();
        Some(previous)
    }

    /// Steps forward again; the mirror of `undo`.
    pub(crate) fn redo(&mut self, current: T) -> Option<T> {
        let next = self.redo.pop()?;
        self.undo.push(current);
        note_edit();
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
    #[test]
    fn the_lanes_undo_newest_first_and_a_new_edit_ends_redo() {
        let mut lanes = UndoLanes::default();
        lanes.record(UndoLane::Params);
        lanes.record(UndoLane::App);
        assert_eq!(lanes.take(UndoStep::Undo), Some(UndoLane::App));
        assert_eq!(lanes.take(UndoStep::Undo), Some(UndoLane::Params));
        assert_eq!(lanes.take(UndoStep::Undo), None);
        assert_eq!(lanes.take(UndoStep::Redo), Some(UndoLane::Params));
        lanes.record(UndoLane::App);
        assert!(!lanes.can(UndoStep::Redo), "a new edit drops the redo");
        assert_eq!(lanes.take(UndoStep::Undo), Some(UndoLane::App));
        assert_eq!(lanes.take(UndoStep::Undo), Some(UndoLane::Params));
    }

    #[test]
    fn a_frames_changes_fold_into_one_edit_that_keeps_the_edge_that_opened_it() {
        let mut w = WorkingCopy::new(0);
        w.change(GestureEdge::Instant, |v| *v = 0);
        assert!(
            w.edge().is_none(),
            "a change that alters nothing is no edit"
        );
        w.change(GestureEdge::Continue, |v| *v = 1);
        w.change(GestureEdge::Begin, |v| *v = 2);
        w.change(GestureEdge::Continue, |v| *v = 3);
        assert_eq!(w.take(), Some((3, GestureEdge::Begin)));
        let mut two_instants = WorkingCopy::new(0);
        two_instants.change(GestureEdge::Instant, |v| *v = 1);
        two_instants.change(GestureEdge::Instant, |v| *v = 2);
        assert_eq!(two_instants.take(), Some((2, GestureEdge::Instant)));
    }
}
