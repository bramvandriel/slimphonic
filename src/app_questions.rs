//! The one confirmation question the main window asks at a time (`Dialogs::question`): whoever
//! asks states the text and what is asked (`Dialogs::ask`), and the answer is dispatched here.

use eframe::egui;

use crate::app_state::Asked;
use crate::SlimphonicApp;

impl SlimphonicApp {
    /// The open question as a modal; once per frame from `update()`.
    pub(crate) fn draw_question(&mut self, ctx: &egui::Context) {
        let Some(q) = &self.dialogs.question else {
            return;
        };
        let answer = crate::ui::confirm_modal(ctx, &q.title, &q.message, &q.buttons, q.cancel);
        if let Some(button) = answer {
            self.answer_question(ctx, button);
        }
    }

    /// `answer_question` for a test that has no frame.
    #[cfg(test)]
    pub(crate) fn answer(&mut self, button: usize) {
        self.answer_question(&egui::Context::default(), button);
    }

    /// Closes the question and acts on `button`, an index into its buttons.
    pub(crate) fn answer_question(&mut self, ctx: &egui::Context, button: usize) {
        let Some(question) = self.dialogs.question.take() else {
            return;
        };
        match question.asked {
            Asked::Told => {}
            // Open may leave out its Save button: `answer_leave` counts as if it were there.
            Asked::Leave(then) => self.answer_leave(ctx, then, button + 3 - question.buttons.len()),
            Asked::LeaveDiverged(then) if button == 0 => self.finish_leaving(ctx, then),
            Asked::TakeOver { piece, all } => {
                match (all.is_empty(), button) {
                    (false, 0) => self.take_over(&all),
                    (false, 1) | (true, 0) => self.take_over(&[piece]),
                    _ => {}
                }
                // The pinned notice the pill sat on went when it was clicked.
                self.show_diverged();
            }
            Asked::DeleteFolder(dir) if button == 0 => {
                if let Err(e) = self.delete_sample_folder(&dir) {
                    self.status.error(e);
                }
            }
            Asked::DeleteForGood(path) if button == 0 => {
                if let Err(e) = self.delete_sample_file_for_good(&path) {
                    self.status.error(e);
                }
            }
            Asked::DeleteTracks(pending) => self.answer_delete(pending, button),
            Asked::Connect(pending) if button == 1 => self.answer_feedback_confirm(pending),
            Asked::LeaveDiverged(_)
            | Asked::DeleteFolder(_)
            | Asked::DeleteForGood(_)
            | Asked::Connect(_) => {}
        }
    }
}
