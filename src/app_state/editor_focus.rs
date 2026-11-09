//! The editor window being brought to the front: every kind `open_editor` opens shares
//! this one retry (`SlimphonicApp::send_editor_focus`).

use crate::editor_window::EditorWindow;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct EditorFocus {
    pub(crate) window: EditorWindow,
    /// `ui_time` the retry ends at.
    pub(crate) until: f64,
}

impl EditorFocus {
    /// A retry for `window`, opened at `now` (`ui_time`).
    pub(crate) fn retry(window: EditorWindow, now: f64) -> Self {
        Self {
            window,
            until: now + crate::VIEWPORT_FOCUS_RETRY_SECS,
        }
    }
}
