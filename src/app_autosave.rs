//! The autosave scheduler: polled with the dirty check, it asks `AutosaveState::due` whether a
//! write is owed and runs it into the project's folder (the hidden one of an unsaved project
//! included). What each tier writes is `app_project_io.rs`'s `save_project`.

use crate::app_state::{ChangePair, SaveTier};
use crate::SlimphonicApp;

impl SlimphonicApp {
    /// Once per dirty check: notes a change in `pair` and writes when one is owed.
    pub(crate) fn autosave_tick(&mut self, pair: ChangePair) {
        let now = self.ui_time;
        self.save.autosave.note_change(now, pair);
        let playing = self.audio.as_ref().is_some_and(|a| a.is_playing());
        let blocked = self.autosave_blocked();
        if let Some(tier) = self.save.autosave.due(now, pair, playing, blocked) {
            // A failed Save As left media in other folders: only a Manual save gathers them, so
            // nothing is written into the new folder until the transport stops and one can run.
            match (self.save.left.is_empty(), tier) {
                (true, _) => self.autosave_write(tier),
                (false, SaveTier::Full) => self.autosave_write(SaveTier::Manual),
                (false, _) => {}
            }
        }
    }

    /// Nothing is written while a take records, an export or a latency measurement runs,
    /// while a dialog decides the project's fate, or in the smoke run.
    pub(crate) fn autosave_blocked(&self) -> bool {
        !self.takes.active_takes.is_empty()
            || self
                .export_dialog
                .as_ref()
                .is_some_and(|dialog| dialog.is_running())
            || self.hardware_buses.measurement.is_some()
            || self.folder_picker.is_some()
            || self.dialogs.quit_dialog_open
            || self.dialogs.new_project_dialog_open
            || self.dialogs.open_question.is_some()
            || self.dialogs.revert_open
            || self.smoke.is_some()
    }

    /// A take has started: the one write allowed while it records, before its first block.
    pub(crate) fn autosave_hook_take_started(&mut self, _track_id: u64) {
        self.autosave_write(SaveTier::Model);
    }

    /// Writes `tier`; a failure goes to the Status bar once per cause, and the next try waits
    /// out the quiet time.
    fn autosave_write(&mut self, tier: SaveTier) {
        if let Err(message) = self.save_project(tier) {
            if self.save.autosave.note_failure(self.ui_time, &message) {
                self.status.error(format!("Autosave failed: {message}"));
            }
        }
    }
}
