//! `InlineRename`: the one in-place rename field every renamable thing
//! uses (track names, Browser sample/MIDI/automation rows, the placed-clip
//! rename popup, Drum Kit pads). Enter or clicking away confirms (Bram,
//! 2026-11-08), Escape cancels, and the field takes focus the frame it opens. A box opened over
//! an item by a gesture; the Name field standing in an editor window's header is `name_field`.

use eframe::egui;

/// Which item (if any) is being renamed, its edit buffer, and a one-shot
/// focus request for the field.
#[derive(Clone, Debug)]
pub(crate) struct InlineRename<Id> {
    target: Option<Id>,
    buffer: String,
    /// The name the rename started from: clicking away without a change
    /// confirms nothing, so no caller makes an empty undo step.
    original: String,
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
            original: String::new(),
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

/// Whether this frame's input holds the rename key: F2 or Ctrl/Cmd+R. The one
/// definition every window checks.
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
    !ctx.egui_wants_keyboard_input() && ctx.input(is_rename_shortcut)
}

/// Where a floating rename popup of `size` goes for the item at `anchor`:
/// centered just above it, or just below when there is no room above,
/// shifted to stay inside `screen`. Returns the popup's rect.
fn rename_popup_rect(anchor: egui::Rect, size: egui::Vec2, screen: egui::Rect) -> egui::Rect {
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
    /// Enter, or a click away with the name changed: the buffer as typed,
    /// untrimmed. After Enter the rename stays open; the caller `finish`es
    /// it once the name is accepted, or leaves it open to let the user
    /// correct a refused one. After a click away it is already closed.
    Confirmed(String),
    /// Escape, or a click away with the name unchanged; the rename is closed.
    Cancelled,
}

impl<Id: PartialEq> InlineRename<Id> {
    /// Starts renaming `target`, seeded with its current name.
    pub(crate) fn start(&mut self, target: Id, current: impl Into<String>) {
        self.target = Some(target);
        self.buffer = current.into();
        self.original = self.buffer.clone();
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
        if escape {
            self.finish();
            RenameEvent::Cancelled
        } else if response.lost_focus() && enter {
            RenameEvent::Confirmed(self.buffer.clone())
        } else if response.lost_focus() {
            // Clicking away is Enter, except that the field closes whatever
            // the caller makes of the name: there is no focus left to correct
            // a refused one in.
            self.finish();
            if self.buffer == self.original {
                RenameEvent::Cancelled
            } else {
                RenameEvent::Confirmed(self.buffer.clone())
            }
        } else {
            RenameEvent::Editing
        }
    }

    /// The rename as a floating window `title`d and keyed `id`, just above `anchor` (its default
    /// spot without one); the confirmed name, the rename closed, or `None` while it is open. Closing
    /// the window cancels.
    pub(crate) fn popup(
        &mut self,
        ctx: &egui::Context,
        id: &'static str,
        title: &str,
        anchor: Option<egui::Rect>,
    ) -> Option<String> {
        let id = egui::Id::new(id);
        // Last frame's measured size; a close estimate on the first.
        let size = egui::AreaState::load(ctx, id)
            .and_then(|state| state.size)
            .unwrap_or(egui::vec2(224.0, 64.0));
        let mut open = true;
        let mut window = egui::Window::new(title)
            .id(id)
            .order(super::DIALOG_ORDER)
            .collapsible(false)
            .resizable(false)
            .open(&mut open);
        if let Some(anchor) = anchor {
            window = window.fixed_pos(rename_popup_rect(anchor, size, ctx.content_rect()).min);
        }
        let mut confirmed = None;
        window.show(ctx, |ui| {
            if let RenameEvent::Confirmed(typed) =
                self.show(ui, |ui, edit| ui.add_sized([200.0, 20.0], edit))
            {
                self.finish();
                confirmed = Some(typed);
            }
        });
        if !open {
            self.finish();
        }
        confirmed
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
        let _ = crate::headless_frame::run_frame(ctx, raw, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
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

    /// A click on empty space beside the field takes its focus away.
    fn click_away(ctx: &egui::Context, rename: &mut InlineRename<u32>) -> RenameEvent {
        let at = egui::pos2(500.0, 500.0);
        let mut press = egui::RawInput::default();
        press.events.push(egui::Event::PointerMoved(at));
        press.events.push(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        let first = frame(ctx, rename, press);
        let mut release = egui::RawInput::default();
        release.events.push(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        match first {
            RenameEvent::Editing => frame(ctx, rename, release),
            done => done,
        }
    }

    #[test]
    fn clicking_away_confirms_a_changed_name_and_closes() {
        let ctx = crate::fonts::context();
        let mut rename = InlineRename::default();
        rename.start(5, "Old");
        frame(&ctx, &mut rename, Default::default());
        *rename.buffer_mut() = "New".to_string();
        assert_eq!(
            click_away(&ctx, &mut rename),
            RenameEvent::Confirmed("New".to_string())
        );
        assert!(rename.target().is_none());
    }

    #[test]
    fn clicking_away_from_an_unchanged_name_confirms_nothing() {
        let ctx = crate::fonts::context();
        let mut rename = InlineRename::default();
        rename.start(5, "Same");
        frame(&ctx, &mut rename, Default::default());
        assert_eq!(click_away(&ctx, &mut rename), RenameEvent::Cancelled);
        assert!(rename.target().is_none());
    }

    #[test]
    fn escape_cancels_a_changed_name() {
        let ctx = crate::fonts::context();
        let mut rename = InlineRename::default();
        rename.start(5, "Old");
        frame(&ctx, &mut rename, Default::default());
        *rename.buffer_mut() = "New".to_string();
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
        let _ = crate::headless_frame::run_frame(&ctx, raw, |ui| {
            let ctx = &ui.ctx().clone();
            pressed = rename_shortcut_pressed(ctx)
        });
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
            let _ = crate::headless_frame::run_frame(&ctx, raw, |ui| {
                let ctx = &ui.ctx().clone();
                egui::CentralPanel::default().show_inside(ui, |ui| {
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
