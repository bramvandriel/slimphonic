//! `name_field`: the Name field at the head of an editor window (the piano roll, the
//! automation editor, the LFO-macher, the Schrittmacher, the Groovebox), keyed by the
//! `EditorWindow` it sits in, so a MIDI clip and an automation clip with the same number
//! never share a buffer. Typing edits a buffer kept in egui memory; Enter or clicking away
//! hands it back for the app to commit (`SlimphonicApp::commit_editor_name`, one undo step),
//! as does Escape, which closes the editor too; an editor closing any other way commits what
//! is still typed (`TypedNames::take`, called by every close). `InlineRename` is the other name field: a
//! temporary box over a row or a track, opened by a gesture and gone once confirmed.

use crate::editor_window::EditorWindow;
use eframe::egui;

/// The field's width in the editors' toolbars and headers (the piano roll's row takes its own).
pub(crate) const NAME_FIELD_WIDTH: f32 = 160.0;

/// The field's widget id in `owner`'s window.
pub(crate) fn name_field_id(owner: EditorWindow) -> egui::Id {
    egui::Id::new(("editor_name_field", owner))
}

fn buffer_id(owner: EditorWindow) -> egui::Id {
    name_field_id(owner).with("buffer")
}

/// The field, `width` wide, showing `name` until it is typed in. Returns the typed text when
/// the field lets go of it, changed or not (the commit compares): Enter, a click elsewhere, or
/// Escape, which also closes the editor (`EditorEscape`), so it keeps the typing as every
/// other close does.
pub(crate) fn name_field(
    ui: &mut egui::Ui,
    owner: EditorWindow,
    name: &str,
    width: f32,
) -> Option<String> {
    let id = name_field_id(owner);
    let mut buffer = ui
        .data(|d| d.get_temp::<String>(buffer_id(owner)))
        .unwrap_or_else(|| name.to_string());
    let response = super::flat_field(ui, |ui| {
        ui.add(
            egui::TextEdit::singleline(&mut buffer)
                .id(id)
                .desired_width(width),
        )
    });
    if response.lost_focus() {
        ui.data_mut(|d| d.remove::<String>(buffer_id(owner)));
        return Some(buffer);
    }
    if response.has_focus() {
        ui.data_mut(|d| d.insert_temp(buffer_id(owner), buffer));
    }
    None
}

/// Gives `owner`'s field the keyboard with `name` selected, so typing replaces it (a new
/// clip's editor opening). Called after the field is drawn, so its text state exists to
/// select in; the focus takes effect the next frame.
pub(crate) fn focus_name_field(ctx: &egui::Context, owner: EditorWindow, name: &str) {
    let id = name_field_id(owner);
    ctx.memory_mut(|m| m.request_focus(id));
    super::select_all_text(ctx, id, name.chars().count());
}

/// The app's way into the fields' buffers, for an editor that closes while its Name field
/// still holds typed text.
pub(crate) struct TypedNames(egui::Context);

impl TypedNames {
    pub(crate) fn new(ctx: &egui::Context) -> Self {
        Self(ctx.clone())
    }

    /// What `owner`'s field holds typed and not yet committed, removing it.
    pub(crate) fn take(&self, owner: EditorWindow) -> Option<String> {
        self.0
            .data_mut(|d| d.remove_temp::<String>(buffer_id(owner)))
    }
}
