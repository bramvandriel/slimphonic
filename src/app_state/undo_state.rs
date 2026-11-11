//! The main window's undo/redo history: the snapshot stacks, the `as_one_undo_step`
//! nesting depth and the plugin-parameter gesture being folded. Written by `app_undo.rs`.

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
}
