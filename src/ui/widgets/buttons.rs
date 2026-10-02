//! Small shared controls: the drag ghost, undo/redo buttons, the plugin
//! wrapper's tab button and the DAW toggle button.

use super::*;

/// The small "🎵 filename" ghost label that follows the cursor during an
/// in-flight app-level drag (`crate::DragPayload`), plus switching this
/// viewport's own cursor to `Grabbing` -- one shared routine every
/// viewport that might show a drag in progress calls, rather than each
/// one growing its own copy of this drawing code. The root window
/// (`update()`) calls this with the payload's full resolved text (some
/// variants need a `self` lookup, e.g. a placed clip's own name); a
/// plugin editor's own separate OS viewport that's a valid cross-window
/// drop target (the Drum Kit's own pads, for a `DragPayload::Wav`) calls
/// it the same way with whatever it can resolve locally, which is why
/// this takes plain `pos`/`text` rather than a `DragPayload` itself —
/// the two callers don't share how they get there, only this one
/// drawing primitive. `pos: None` (the drag hasn't reached this
/// viewport this frame, or has no position) still sets the cursor, for
/// consistency with a drag genuinely being in progress, but draws
/// nothing.
pub(crate) fn draw_drag_ghost(
    ctx: &egui::Context,
    pos: Option<egui::Pos2>,
    text: impl Into<egui::WidgetText>,
) {
    ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
    let Some(pos) = pos else {
        return;
    };
    egui::Area::new(egui::Id::new("dragging_ghost"))
        .fixed_pos(pos + egui::vec2(4.0, 4.0))
        .order(egui::Order::Tooltip)
        .interactable(false)
        .show(ctx, |ui| {
            egui::Frame::popup(&ctx.style()).show(ui, |ui| {
                ui.label(text);
            });
        });
}

/// An editor window's ↶/↷ toolbar buttons plus Ctrl+Z / Ctrl+Y (and
/// Ctrl+Shift+Z) over its own `EditHistory`. Returns the state to
/// restore when a step was taken; `current` is only called then, to
/// snapshot what the step leaves behind. Shared by the piano roll and
/// the automation clip editor so both undo the same way.
pub(crate) fn undo_redo_controls<T: Clone>(
    ui: &mut egui::Ui,
    history: &mut crate::edit_history::EditHistory<T>,
    current: impl FnOnce() -> T,
) -> Option<T> {
    use crate::edit_history::UndoStep;
    match undo_redo_request(ui, history.can_undo(), history.can_redo(), true)? {
        UndoStep::Undo => history.undo(current()),
        UndoStep::Redo => history.redo(current()),
    }
}

/// The ↶/↷ buttons plus, when `keys`, Ctrl+Z / Ctrl+Y (and Ctrl+Shift+Z)
/// from this window's own input; the step asked for, if it can be taken.
pub(crate) fn undo_redo_request(
    ui: &mut egui::Ui,
    can_undo: bool,
    can_redo: bool,
    keys: bool,
) -> Option<crate::edit_history::UndoStep> {
    use crate::edit_history::UndoStep;
    let (undo_key, redo_key) = ui.input(|i| {
        let ctrl = i.modifiers.command && keys;
        (
            ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::Z),
            (ctrl && i.modifiers.shift && i.key_pressed(egui::Key::Z))
                || (ctrl && i.key_pressed(egui::Key::Y)),
        )
    });
    let undo_clicked = ui
        .add_enabled(can_undo, egui::Button::new("↶"))
        .on_hover_text("Undo (Ctrl+Z)")
        .clicked();
    let redo_clicked = ui
        .add_enabled(can_redo, egui::Button::new("↷"))
        .on_hover_text("Redo (Ctrl+Y)")
        .clicked();
    if (undo_key || undo_clicked) && can_undo {
        Some(UndoStep::Undo)
    } else if (redo_key || redo_clicked) && can_redo {
        Some(UndoStep::Redo)
    } else {
        None
    }
}

/// A tab-strip button: flat, only its top corners rounded, no visible
/// border, with a thin accent underline while selected -- reads as an
/// actual tab rather than a toggle-button pill (a plain `SelectableLabel`,
/// what the instrument/effect wrapper's Native/Generic strip
/// used before). Used only for that strip; not a general replacement
/// for `SelectableLabel` elsewhere.
/// An abstracted, flat take on the classic notebook-tab look (requested
/// live: "abstract version of the old-fashioned tabs in Windows 95" —
/// the previous version, a plain `SelectableLabel`-style pill, still
/// read as a button). Not literal 3D bevels — nothing else in this
/// app's flat palette has that — but the same *structural* cue: every
/// inactive tab sits a few px shorter than the active one (receding
/// behind it, the way an unselected notebook tab sits further back)
/// with a duller face, and the strip's shared baseline groove runs
/// under every inactive tab but stops under the active one, reading as
/// "this tab opens straight through into the content below; the others
/// are walled off from it." The groove is drawn per tab (skipped when
/// `selected`) rather than once for the whole strip, so adjacent calls
/// still read as one continuous line with a gap — this deliberately
/// avoids trying to match the active tab's own fill to whatever the
/// content area below actually shows, which for the Native tab is a
/// foreign embedded window that can be any color at all.
pub(crate) fn wrapper_tab_button(ui: &mut egui::Ui, selected: bool, label: &str) -> egui::Response {
    let text_color = if selected {
        ui.visuals().text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    let galley = ui.painter().layout_no_wrap(
        label.to_string(),
        egui::FontId::proportional(crate::UI_FONT_SIZE),
        text_color,
    );
    let h_pad = 8.0;
    let width = galley.size().x + h_pad * 2.0;
    let (full_rect, response) = ui.allocate_exact_size(
        egui::vec2(width, ui.available_height()),
        egui::Sense::click(),
    );
    // Recedes from the top when inactive; the bottom edge (where the
    // baseline groove and the content boundary both sit) never moves.
    let inset = if selected { 0.0 } else { 4.0 };
    let tab_rect = egui::Rect::from_min_max(
        egui::pos2(full_rect.left(), full_rect.top() + inset),
        full_rect.max,
    );
    if ui.is_rect_visible(full_rect) {
        let painter = ui.painter();
        let rounding = egui::Rounding {
            nw: 4.0,
            ne: 4.0,
            sw: 0.0,
            se: 0.0,
        };
        let fill = if selected {
            ui.visuals().extreme_bg_color
        } else if response.hovered() {
            ui.visuals().faint_bg_color
        } else {
            ui.visuals().faint_bg_color.gamma_multiply(0.6)
        };
        painter.rect_filled(tab_rect, rounding, fill);
        painter.galley(tab_rect.center() - galley.size() / 2.0, galley, text_color);
        if !selected {
            painter.hline(
                tab_rect.x_range(),
                full_rect.bottom() - 1.0,
                egui::Stroke::new(1.0_f32, ui.visuals().weak_text_color()),
            );
        }
    }
    response
}

/// A small on/off glyph button shared by the main window's own toggle-
/// style controls (the transport row's Record/Metronome, a track's
/// Mute/Solo): filled with `on_fill` while on, the theme's own neutral
/// inactive fill while off, with white text/glyph while on regardless
/// of hover -- a plain `egui::Button`'s own text color follows hover/
/// interaction state, not a caller-supplied fill, so an "on" button
/// read as washed-out grey against its own bright fill until actually
/// hovered (reported live: Metronome, Record, Snap). `button_size`: the
/// caller's own fixed button size, so a row of same-sized toggles
/// doesn't resize itself in and out of alignment as buttons switch on
/// and off. `font_size: None` uses the theme's own default button text
/// size; `Some(px)` for a smaller glyph (Mute/Solo's own "M"/"S").
pub(crate) fn daw_toggle_button(
    ui: &mut egui::Ui,
    button_size: egui::Vec2,
    on: bool,
    glyph: &str,
    font_size: Option<f32>,
    on_fill: egui::Color32,
) -> egui::Response {
    let text_color = if on {
        egui::Color32::WHITE
    } else {
        ui.visuals().text_color()
    };
    let fill = if on {
        on_fill
    } else {
        ui.visuals().widgets.inactive.bg_fill
    };
    let mut text = egui::RichText::new(glyph).color(text_color);
    if let Some(size) = font_size {
        text = text.size(size);
    }
    ui.add_sized(button_size, egui::Button::new(text).fill(fill))
}
