//! The main window's undo/redo history: the snapshot stacks, the `as_one_undo_step`
//! nesting depth, the plugin-parameter gesture being folded and the open gesture's revision.
//! Written by `app_undo.rs`.

use crate::edit_history::GestureEdge;
use crate::{app_undo, param_undo};

#[derive(Default)]
pub(crate) struct UndoState {
    /// App-level undo (structural actions); MIDI clips have their own.
    pub(crate) undo_stack: Vec<app_undo::AppSnapshot>,
    pub(crate) redo_stack: Vec<app_undo::AppSnapshot>,
    /// Nesting depth of `as_one_undo_step`; above 0, checkpoints are folded
    /// into the group's own.
    pub(crate) group_depth: u32,
    /// The plugin parameters the main window's current gesture has changed
    /// (`with_main_window_edits`); its step is pushed when the gesture ends.
    pub(crate) param_gesture: param_undo::Gesture,
    /// The edit revision the open gesture's last frame left (`gesture_step`): a `Continue`
    /// folds into the step on top only while nothing else has moved the revision since.
    pub(crate) gesture: Option<u64>,
    /// The serial the newest step was given; steps are numbered as they are made.
    pub(crate) serial: u64,
}

/// Where the history stood at one moment (`SlimphonicApp::undo_mark`): the newest step's
/// serial and the edit revision. Unlike the stack's length it still tells, once the history is
/// full and drops its oldest step, whether a step was made since.
#[derive(Clone, Copy, Debug)]
pub(crate) struct UndoMark {
    pub(crate) serial: u64,
    pub(crate) revision: u64,
}

impl UndoState {
    /// Empties Undo and Redo: a step names every library path, so a step cannot outlive a
    /// file that moved.
    pub(crate) fn clear_history(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
    }

    /// A gesture frame the app found changed nothing and made no step for: after a refused
    /// `Begin`, the gesture's `Continue`s must open their own step, not join the one below.
    pub(crate) fn frame_changed_nothing(&mut self, edge: GestureEdge) {
        if edge != GestureEdge::Continue {
            self.gesture = None;
        }
    }
}
