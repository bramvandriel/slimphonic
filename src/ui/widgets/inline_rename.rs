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

/// Selects all `char_count` characters of the `TextEdit` with widget id
/// `id`, so typing replaces them.
pub(crate) fn select_all_text(ctx: &egui::Context, id: egui::Id, char_count: usize) {
    if let Some(mut state) = egui::TextEdit::load_state(ctx, id) {
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(char_count),
            )));
        egui::TextEdit::store_state(ctx, id, state);
    }
}

/// Whether this frame's input holds the rename key: F2 (REAPER) or
/// Ctrl/Cmd+R (Ableton, Bitwig). The one definition every window checks.
/// Shift-click never renames: Shift is range selection.
pub(crate) fn is_rename_shortcut(input: &egui::InputState) -> bool {
    let m = input.modifiers;
    let f2 = !m.command && !m.alt && input.key_pressed(egui::Key::F2);
    let cmd_r = m.command && !m.shift && !m.alt && input.key_pressed(egui::Key::R);
    f2 || cmd_r
}

/// The rename key in `ctx`'s window, never while a widget (a text field)
/// has keyboard focus: there F2 and Ctrl+R belong to the field.
pub(crate) fn rename_shortcut_pressed(ctx: &egui::Context) -> bool {
    !ctx.wants_keyboard_input() && ctx.input(is_rename_shortcut)
}

/// Where a floating rename popup of `size` goes for the item at `anchor`:
/// centered just above it, or just below when there is no room above,
/// shifted to stay inside `screen`. Returns the popup's rect.
pub(crate) fn rename_popup_rect(
    anchor: egui::Rect,
    size: egui::Vec2,
    screen: egui::Rect,
) -> egui::Rect {
    const GAP: f32 = 4.0;
    let top = if anchor.top() - GAP - size.y >= screen.top() {
        anchor.top() - GAP - size.y
    } else {
        anchor.bottom() + GAP
    };
    let top = top.min(screen.bottom() - size.y).max(screen.top());
    let left = (anchor.center().x - size.x / 2.0)
        .min(screen.right() - size.x)
        .max(screen.left());
    egui::Rect::from_min_size(egui::pos2(left, top), size)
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
        let buffer = &mut self.buffer;
        let response = super::flat_field(ui, |ui| add(ui, egui::TextEdit::singleline(buffer)));
        if self.needs_focus {
            response.request_focus();
            if self.select_all {
                select_all_text(ui.ctx(), response.id, self.buffer.chars().count());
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
        let ctx = crate::fonts::context();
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
        let ctx = crate::fonts::context();
        let mut rename = InlineRename::default();
        rename.start(1, "Name");
        frame(&ctx, &mut rename, Default::default());
        assert_eq!(
            frame(&ctx, &mut rename, key(egui::Key::Escape)),
            RenameEvent::Cancelled
        );
        assert!(rename.target().is_none());
    }

    fn shortcut(k: egui::Key, modifiers: egui::Modifiers) -> bool {
        let ctx = crate::fonts::context();
        let mut raw = key(k);
        raw.modifiers = modifiers;
        if let egui::Event::Key { modifiers: m, .. } = &mut raw.events[0] {
            *m = modifiers;
        }
        let mut pressed = false;
        let _ = ctx.run(raw, |ctx| pressed = rename_shortcut_pressed(ctx));
        pressed
    }

    #[test]
    fn f2_and_ctrl_r_are_the_rename_shortcut() {
        assert!(shortcut(egui::Key::F2, egui::Modifiers::NONE));
        assert!(shortcut(egui::Key::R, egui::Modifiers::COMMAND));
        assert!(
            !shortcut(egui::Key::R, egui::Modifiers::NONE),
            "a bare R is a note"
        );
        assert!(!shortcut(
            egui::Key::R,
            egui::Modifiers::COMMAND | egui::Modifiers::SHIFT
        ));
        assert!(!shortcut(egui::Key::F3, egui::Modifiers::NONE));
    }

    /// While a text field has focus, F2 and Ctrl+R are the field's.
    #[test]
    fn no_rename_shortcut_while_a_text_field_has_focus() {
        let ctx = crate::fonts::context();
        let mut text = String::new();
        let mut pressed = None;
        for raw in [Default::default(), key(egui::Key::F2)] {
            let _ = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.text_edit_singleline(&mut text).request_focus();
                });
                pressed = Some(rename_shortcut_pressed(ctx));
            });
        }
        assert_eq!(pressed, Some(false));
    }

    #[test]
    fn the_rename_popup_sits_just_above_its_clip() {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        let size = egui::vec2(200.0, 60.0);
        let clip = egui::Rect::from_min_max(egui::pos2(300.0, 300.0), egui::pos2(400.0, 340.0));
        let popup = rename_popup_rect(clip, size, screen);
        assert_eq!(popup.size(), size);
        assert!(popup.bottom() <= clip.top() && popup.bottom() > clip.top() - 10.0);
        assert_eq!(popup.center().x, clip.center().x);
    }

    #[test]
    fn the_rename_popup_goes_below_a_clip_with_no_room_above_and_stays_on_screen() {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        let size = egui::vec2(200.0, 60.0);
        // Near the top-left corner: below it, pushed right onto the screen.
        let clip = egui::Rect::from_min_max(egui::pos2(-50.0, 20.0), egui::pos2(40.0, 60.0));
        let popup = rename_popup_rect(clip, size, screen);
        assert!(popup.top() >= clip.bottom());
        assert!(screen.contains_rect(popup), "{popup:?}");
        // Near the right edge: pulled left onto the screen.
        let clip = egui::Rect::from_min_max(egui::pos2(760.0, 300.0), egui::pos2(900.0, 340.0));
        assert!(screen.contains_rect(rename_popup_rect(clip, size, screen)));
    }

    #[test]
    fn finish_if_only_touches_a_matching_rename() {
        let mut rename = InlineRename::default();
        rename.start(3, "x");
        rename.finish_if(&4);
        assert!(rename.is(&3));
        rename.finish_if(&3);
        assert!(rename.target().is_none());
    }
}
