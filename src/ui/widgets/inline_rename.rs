//! `InlineRename`: the one in-place rename field every renamable thing
//! uses (track names, Browser sample/MIDI/automation rows, the placed-clip
//! rename popup, Drum Kit pads). Enter confirms, Escape or clicking away
//! cancels, and the field takes focus the frame it opens.

use eframe::egui;

/// Which item (if any) is being renamed, its edit buffer, and a one-shot
/// focus request for the field.
#[derive(Clone, Debug)]
pub(crate) struct InlineRename<Id> {
    target: Option<Id>,
    buffer: String,
    needs_focus: bool,
    /// Select the whole name when the field takes focus, so typing
    /// replaces it.
    select_all: bool,
}

impl<Id> Default for InlineRename<Id> {
    fn default() -> Self {
        Self {
            target: None,
            buffer: String::new(),
            needs_focus: false,
            select_all: false,
        }
    }
}

/// What one frame of `InlineRename::show` came to.
#[derive(Debug, PartialEq)]
pub(crate) enum RenameEvent {
    /// Still editing (or nothing being renamed).
    Editing,
    /// Enter: the buffer as typed, untrimmed. The rename stays open; the
    /// caller `finish`es it once the name is accepted, or leaves it open
    /// to let the user correct a refused one.
    Confirmed(String),
    /// Escape or focus lost without Enter; the rename is closed.
    Cancelled,
}

impl<Id: PartialEq> InlineRename<Id> {
    /// Starts renaming `target`, seeded with its current name.
    pub(crate) fn start(&mut self, target: Id, current: impl Into<String>) {
        self.target = Some(target);
        self.buffer = current.into();
        self.needs_focus = true;
        self.select_all = false;
    }

    /// `start`, with the name selected so typing replaces it.
    pub(crate) fn start_selecting_all(&mut self, target: Id, current: impl Into<String>) {
        self.start(target, current);
        self.select_all = true;
    }

    pub(crate) fn target(&self) -> Option<&Id> {
        self.target.as_ref()
    }

    pub(crate) fn is(&self, target: &Id) -> bool {
        self.target.as_ref() == Some(target)
    }

    /// Closes the rename, whatever it was for.
    pub(crate) fn finish(&mut self) {
        self.target = None;
    }

    /// Closes the rename if it is for `target` (the item went away).
    pub(crate) fn finish_if(&mut self, target: &Id) {
        if self.is(target) {
            self.finish();
        }
    }

    /// Re-keys the open rename, e.g. after the item moved.
    pub(crate) fn map_target(&mut self, f: impl FnOnce(Id) -> Id) {
        self.target = self.target.take().map(f);
    }

    #[cfg(test)]
    pub(crate) fn buffer(&self) -> &str {
        &self.buffer
    }

    #[cfg(test)]
    pub(crate) fn buffer_mut(&mut self) -> &mut String {
        &mut self.buffer
    }

    /// Draws the field for the open rename: `add` places the given
    /// `TextEdit` (sized, aligned, styled as its spot needs) and returns
    /// its response. Call only while `target` is the item drawn here.
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        add: impl FnOnce(&mut egui::Ui, egui::TextEdit<'_>) -> egui::Response,
    ) -> RenameEvent {
        let response = add(ui, egui::TextEdit::singleline(&mut self.buffer));
        if self.needs_focus {
            response.request_focus();
            if self.select_all {
                if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), response.id) {
                    state
                        .cursor
                        .set_char_range(Some(egui::text::CCursorRange::two(
                            egui::text::CCursor::new(0),
                            egui::text::CCursor::new(self.buffer.chars().count()),
                        )));
                    egui::TextEdit::store_state(ui.ctx(), response.id, state);
                }
            }
            self.needs_focus = false;
        }
        let enter = ui.input(|inp| inp.key_pressed(egui::Key::Enter));
        let escape = ui.input(|inp| inp.key_pressed(egui::Key::Escape));
        if response.lost_focus() && enter {
            RenameEvent::Confirmed(self.buffer.clone())
        } else if escape || (response.lost_focus() && !enter) {
            self.finish();
            RenameEvent::Cancelled
        } else {
            RenameEvent::Editing
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(k: egui::Key) -> egui::RawInput {
        let mut raw = egui::RawInput::default();
        raw.events.push(egui::Event::Key {
            key: k,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        raw
    }

    fn frame(
        ctx: &egui::Context,
        rename: &mut InlineRename<u32>,
        raw: egui::RawInput,
    ) -> RenameEvent {
        let mut event = RenameEvent::Editing;
        let _ = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                event = rename.show(ui, |ui, edit| ui.add(edit));
            });
        });
        event
    }

    #[test]
    fn enter_confirms_with_the_buffer_and_leaves_closing_to_the_caller() {
        let ctx = egui::Context::default();
        let mut rename = InlineRename::default();
        rename.start(7, "Old");
        assert_eq!(
            frame(&ctx, &mut rename, Default::default()),
            RenameEvent::Editing
        );
        *rename.buffer_mut() = "New ".to_string();
        assert_eq!(
            frame(&ctx, &mut rename, key(egui::Key::Enter)),
            RenameEvent::Confirmed("New ".to_string())
        );
        assert!(rename.is(&7), "still open until the caller finishes it");
        rename.finish();
        assert!(rename.target().is_none());
    }

    #[test]
    fn escape_cancels_and_closes() {
        let ctx = egui::Context::default();
        let mut rename = InlineRename::default();
        rename.start(1, "Name");
        frame(&ctx, &mut rename, Default::default());
        assert_eq!(
            frame(&ctx, &mut rename, key(egui::Key::Escape)),
            RenameEvent::Cancelled
        );
        assert!(rename.target().is_none());
    }

    #[test]
    fn finish_if_and_map_target_only_touch_a_matching_rename() {
        let mut rename = InlineRename::default();
        rename.start(3, "x");
        rename.finish_if(&4);
        assert!(rename.is(&3));
        rename.map_target(|i| i + 1);
        assert!(rename.is(&4));
        rename.finish_if(&4);
        assert!(rename.target().is_none());
    }
}
