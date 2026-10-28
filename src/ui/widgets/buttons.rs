//! Small shared controls: the drag ghost, undo/redo buttons and the DAW
//! toggle button.

use super::*;
use crate::ui::icons;

/// The small "{SAMPLE} filename" ghost label that follows the cursor during an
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

/// Wide enough that the glyph is never clipped, whatever the button padding.
const UNDO_REDO_MIN_SIZE: egui::Vec2 = egui::vec2(24.0, 18.0);
/// The pair's own tight padding and gap: a wrapper window's top row also
/// holds the tabs, the sidechain picker and the header knob.
const UNDO_REDO_PADDING: egui::Vec2 = egui::vec2(4.0, 1.0);
const UNDO_REDO_GAP: f32 = 2.0;

/// An editor window's ↩/↪ toolbar buttons plus Ctrl+Z / Ctrl+Y (and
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

/// The ↩/↪ buttons plus, when `keys`, Ctrl+Z / Ctrl+Y (and Ctrl+Shift+Z)
/// from this window's own input; the step asked for, if it can be taken.
pub(crate) fn undo_redo_request(
    ui: &mut egui::Ui,
    can_undo: bool,
    can_redo: bool,
    keys: bool,
) -> Option<crate::edit_history::UndoStep> {
    undo_redo_buttons(ui, can_undo, can_redo, keys, false)
}

/// [`undo_redo_request`] as two DAW [`pill_painted`] buttons (the Top menu).
pub(crate) fn undo_redo_request_daw(
    ui: &mut egui::Ui,
    can_undo: bool,
    can_redo: bool,
) -> Option<crate::edit_history::UndoStep> {
    undo_redo_buttons(ui, can_undo, can_redo, false, true)
}

fn undo_redo_buttons(
    ui: &mut egui::Ui,
    can_undo: bool,
    can_redo: bool,
    keys: bool,
    faced: bool,
) -> Option<crate::edit_history::UndoStep> {
    use crate::edit_history::UndoStep;
    let (undo_key, redo_key) = undo_redo_keys(ui, keys);
    let add = |ui: &mut egui::Ui, enabled: bool, glyph: &str| {
        if faced {
            let size = egui::vec2(
                UNDO_REDO_MIN_SIZE.x.max(ui.spacing().interact_size.y),
                ui.spacing().interact_size.y,
            );
            let accent = crate::theme::palette().daw_accent;
            pill_painted(ui, size, false, accent, enabled, |painter, rect, color| {
                let font = egui::FontId::proportional(crate::UI_FONT_SIZE);
                let galley = painter.layout_no_wrap(glyph.to_owned(), font, color);
                let at = egui::Align2::CENTER_CENTER.anchor_size(rect.center(), galley.size());
                painter.galley(at.min, galley, color);
            })
        } else {
            // not a pill: the plain-faced undo/redo pair (`faced` false)
            ui.add_enabled(
                enabled,
                egui::Button::new(glyph).min_size(UNDO_REDO_MIN_SIZE),
            )
        }
    };
    let (undo_clicked, redo_clicked) = ui
        .scope(|ui| {
            ui.spacing_mut().button_padding = UNDO_REDO_PADDING;
            ui.spacing_mut().item_spacing.x = UNDO_REDO_GAP;
            let undo = add(ui, can_undo, icons::UNDO)
                .on_hover_text("Undo (Ctrl+Z)")
                .clicked();
            let redo = add(ui, can_redo, icons::REDO)
                .on_hover_text("Redo (Ctrl+Y)")
                .clicked();
            (undo, redo)
        })
        .inner;
    if (undo_key || undo_clicked) && can_undo {
        Some(UndoStep::Undo)
    } else if (redo_key || redo_clicked) && can_redo {
        Some(UndoStep::Redo)
    } else {
        None
    }
}

/// [`undo_redo_request`] without the buttons, for an editor that leaves undo
/// to the keys alone.
pub(crate) fn undo_redo_key_request(
    ui: &egui::Ui,
    can_undo: bool,
    can_redo: bool,
) -> Option<crate::edit_history::UndoStep> {
    use crate::edit_history::UndoStep;
    let (undo, redo) = undo_redo_keys(ui, true);
    if undo && can_undo {
        Some(UndoStep::Undo)
    } else if redo && can_redo {
        Some(UndoStep::Redo)
    } else {
        None
    }
}

/// Ctrl+Z, and Ctrl+Y or Ctrl+Shift+Z, from this window's own input, when `keys`.
fn undo_redo_keys(ui: &egui::Ui, keys: bool) -> (bool, bool) {
    ui.input(|i| {
        let ctrl = i.modifiers.command && keys;
        (
            ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::Z),
            (ctrl && i.modifiers.shift && i.key_pressed(egui::Key::Z))
                || (ctrl && i.key_pressed(egui::Key::Y)),
        )
    })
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
    daw_toggle_button_painted(ui, button_size, on, on_fill, |painter, rect, color| {
        let mut font = egui::FontId::proportional(crate::UI_FONT_SIZE);
        if let Some(size) = font_size {
            font.size = size;
        }
        let galley = painter.layout_no_wrap(glyph.to_owned(), font, color);
        let at = egui::Align2::CENTER_CENTER.anchor_size(rect.center(), galley.size());
        painter.galley(at.min, galley, color);
    })
}

/// `daw_toggle_button` with a caller-painted glyph (`paint(painter, button rect, glyph
/// colour)`). Always exactly `button_size`: a glyph wider than the button is clipped, never
/// allowed to widen it, so a row of toggles keeps one size. `on_fill` is also the faint
/// tint a hovered, unlit button takes.
pub(crate) fn daw_toggle_button_painted(
    ui: &mut egui::Ui,
    button_size: egui::Vec2,
    on: bool,
    on_fill: egui::Color32,
    paint: impl FnOnce(&egui::Painter, egui::Rect, egui::Color32),
) -> egui::Response {
    pill_painted(ui, button_size, on, on_fill, true, paint)
}

/// The pill's corner radius: every DAW button and toggle, one shape.
pub(crate) const PILL_ROUNDING: f32 = 3.0;

/// How far a hovered, unlit pill leans toward its accent.
const PILL_HOVER_TINT: f32 = 0.22;

/// The one button primitive of the DAW chrome: a button or a toggle, text or a painted
/// glyph, `size` exactly. Off: the theme's inactive fill. Hovered: a faint wash of `accent`,
/// the label in the strong text colour, and a square of the hovered outline colour drawn
/// exactly behind the rounded face, so only its four corners show. On: `accent`, white
/// label. Every face has the subtle gradient (`look::fill_rect`). Disabled: no hover, the
/// label weak, no clicks.
pub(crate) fn pill_painted(
    ui: &mut egui::Ui,
    size: egui::Vec2,
    on: bool,
    accent: egui::Color32,
    enabled: bool,
    paint: impl FnOnce(&egui::Painter, egui::Rect, egui::Color32),
) -> egui::Response {
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let visuals = ui.visuals();
    let base = visuals.widgets.inactive.bg_fill;
    let hovered = enabled && response.hovered();
    let (fill, color) = if on {
        let fill = if hovered {
            super::look::lighten(accent, 0.08)
        } else {
            accent
        };
        (fill, egui::Color32::WHITE)
    } else if hovered {
        (
            base.lerp_to_gamma(accent, PILL_HOVER_TINT),
            visuals.strong_text_color(),
        )
    } else if enabled {
        (base, visuals.text_color())
    } else {
        (base, visuals.weak_text_color())
    };
    if ui.is_rect_visible(rect) {
        let painter = ui.painter().with_clip_rect(rect);
        if hovered {
            // Exactly the face's rect, unrounded: only the corners show around it.
            painter.rect_filled(rect, 0.0, visuals.widgets.hovered.bg_stroke.color);
        }
        super::look::fill_rect(&painter, rect, PILL_ROUNDING, fill);
        paint(&painter, rect, color);
        #[cfg(test)]
        ui.ctx()
            .data_mut(|d| d.insert_temp(response.id.with("toggle_fill"), fill));
    }
    response
}

/// An input field or a flat dropdown in the DAW chrome (the tempo box, Time signature,
/// Grid): `add` draws it with the pill's corner radius and no outline of its own; hovered,
/// a square of the hovered outline colour goes exactly behind it, as a pill's does, so only
/// its four corners show.
pub(crate) fn flat_field(
    ui: &mut egui::Ui,
    add: impl FnOnce(&mut egui::Ui) -> egui::Response,
) -> egui::Response {
    let slot = ui.painter().add(egui::Shape::Noop);
    let response = ui
        .scope(|ui| {
            let widgets = &mut ui.visuals_mut().widgets;
            for v in [
                &mut widgets.inactive,
                &mut widgets.hovered,
                &mut widgets.active,
                &mut widgets.open,
            ] {
                v.bg_stroke = egui::Stroke::NONE;
                v.expansion = 0.0;
                v.rounding = egui::Rounding::same(PILL_ROUNDING);
            }
            add(ui)
        })
        .inner;
    if response.hovered() {
        let color = ui.visuals().widgets.hovered.bg_stroke.color;
        ui.painter()
            .set(slot, egui::Shape::rect_filled(response.rect, 0.0, color));
    }
    response
}

/// The width a text pill needs for `text`: its measured label plus the button padding.
pub(crate) fn pill_width(ui: &egui::Ui, text: &str) -> f32 {
    let font = egui::FontId::proportional(crate::UI_FONT_SIZE);
    ui.painter()
        .layout_no_wrap(text.to_owned(), font, egui::Color32::WHITE)
        .size()
        .x
        + 2.0 * ui.spacing().button_padding.x
}

/// A text pill `width` wide (its label's own width when `None`), cut with an ellipsis if
/// it doesn't fit: [`pill_painted`] with a label.
pub(crate) fn pill(
    ui: &mut egui::Ui,
    text: &str,
    width: Option<f32>,
    on: bool,
    accent: egui::Color32,
    enabled: bool,
) -> egui::Response {
    let width = width.unwrap_or_else(|| pill_width(ui, text));
    let size = egui::vec2(width, ui.spacing().interact_size.y);
    let pad = ui.spacing().button_padding.x;
    pill_painted(ui, size, on, accent, enabled, |painter, rect, color| {
        let font = egui::FontId::proportional(crate::UI_FONT_SIZE);
        let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
        job.wrap = egui::text::TextWrapping::truncate_at_width((rect.width() - 2.0 * pad).max(0.0));
        let galley = painter.layout_job(job);
        let at = egui::Align2::CENTER_CENTER.anchor_size(rect.center(), galley.size());
        painter.galley(at.min, galley, color);
    })
}

/// A plain text button in the DAW chrome: a [`pill`] in the DAW accent, never lit.
pub(crate) fn pill_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    pill(
        ui,
        text,
        None,
        false,
        crate::theme::palette().daw_accent,
        true,
    )
}

/// [`pill_button`] that can be disabled (greyed, no hover, no clicks).
pub(crate) fn pill_button_enabled(ui: &mut egui::Ui, text: &str, enabled: bool) -> egui::Response {
    pill(
        ui,
        text,
        None,
        false,
        crate::theme::palette().daw_accent,
        enabled,
    )
}

/// A text toggle in the DAW chrome (Snap, Show all): a [`pill`] lit with the DAW accent.
pub(crate) fn pill_toggle(ui: &mut egui::Ui, text: &str, on: bool) -> egui::Response {
    pill(ui, text, None, on, crate::theme::palette().daw_accent, true)
}

/// A small hand-painted round button (a `+`/`-` step) in `rect`, whose
/// bounding square is also the hit area. Pill colours: the extreme-bg
/// fill, the hovered fill under the pointer; `enabled == false` dims it
/// and ignores presses. The glyph is centred from its measured galley.
pub(crate) fn round_step_button(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    id: egui::Id,
    glyph: &str,
    enabled: bool,
) -> egui::Response {
    let sense = if enabled {
        egui::Sense::click_and_drag()
    } else {
        egui::Sense::hover()
    };
    let response = ui.interact(rect, id, sense);
    let visuals = ui.visuals().clone();
    let hovered = enabled && response.hovered();
    let fill = if hovered {
        visuals.widgets.hovered.bg_fill
    } else {
        visuals.extreme_bg_color
    };
    let stroke = if hovered {
        visuals.widgets.hovered.bg_stroke
    } else {
        visuals.widgets.noninteractive.bg_stroke
    };
    let text_color = if enabled {
        visuals.text_color()
    } else {
        visuals.text_color().gamma_multiply(0.4)
    };
    let galley = ui.painter().layout_no_wrap(
        glyph.to_owned(),
        egui::FontId::proportional(crate::UI_FONT_SIZE - 3.0),
        text_color,
    );
    let galley_rect = egui::Align2::CENTER_CENTER.anchor_size(rect.center(), galley.size());
    let painter = ui.painter();
    painter.circle(rect.center(), rect.width() / 2.0, fill, stroke);
    painter.galley(galley_rect.min, galley, text_color);
    #[cfg(test)]
    ui.ctx()
        .data_mut(|d| d.insert_temp(response.id.with("round_step_glyph"), galley_rect));
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

/// An on/off switch drawn as the power symbol (`icons::paint_power`): the accent
/// (`selection.bg_fill`) while on, the weak text grey while off, a faint disc on hover; a click
/// is the caller's to apply. One size with egui's radio button, which it replaces.
pub(crate) fn power_toggle(ui: &mut egui::Ui, on: bool) -> egui::Response {
    let side = ui.spacing().interact_size.y;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let visuals = ui.visuals();
        if response.hovered() {
            ui.painter().circle_filled(
                rect.center(),
                side / 2.0,
                visuals.widgets.hovered.weak_bg_fill,
            );
        }
        let color = if on {
            visuals.selection.bg_fill
        } else {
            visuals.weak_text_color()
        };
        let stroke = egui::Stroke::new((side / 10.0).max(1.2), color);
        icons::paint_power(ui.painter(), rect.shrink(side * 0.15), stroke);
    }
    response
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_buttons_are_wide_enough_for_their_glyph() {
        let ctx = crate::fonts::context();
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let r = ui.add(
                    egui::Button::new(crate::ui::icons::UNDO).min_size(super::UNDO_REDO_MIN_SIZE),
                );
                assert!(r.rect.width() >= super::UNDO_REDO_MIN_SIZE.x);
                assert!(r.rect.height() <= crate::ui::widgets::TAB_STRIP_HEIGHT);
            });
        });
    }

    /// The pair stays compact (it used to take about 100 px of a wrapper
    /// window's top row and push the header knob onto the redo button).
    #[test]
    fn the_pair_is_narrow_and_close_together() {
        let ctx = crate::fonts::context();
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                // The app's breathing room widens every button's padding.
                ui.spacing_mut().button_padding.x = 16.0;
                ui.spacing_mut().item_spacing.x = 8.0;
                let rect = ui
                    .horizontal(|ui| {
                        super::undo_redo_request(ui, true, true, false);
                    })
                    .response
                    .rect;
                assert!(
                    rect.width() <= 2.0 * 28.0 + super::UNDO_REDO_GAP,
                    "{}",
                    rect.width()
                );
            });
        });
    }
}
