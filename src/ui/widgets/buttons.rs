//! Small shared controls: the drag ghost, undo/redo buttons and the DAW
//! toggle button.

use super::*;
use crate::texts;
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
    draw_ghost_with(ctx, pos, |ui| {
        ui.label(text);
    });
}

fn draw_ghost_with(
    ctx: &egui::Context,
    pos: Option<egui::Pos2>,
    add_contents: impl FnOnce(&mut egui::Ui),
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
            egui::Frame::popup(&ctx.global_style()).show(ui, add_contents);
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
/// snapshot what the step leaves behind. The automation clip editor's; the
/// piano roll takes [`undo_redo_request`]'s step through `MidiClip::step_history`.
pub(crate) fn undo_redo_controls<T: Clone>(
    ui: &mut egui::Ui,
    history: &mut crate::edit_history::EditHistory<T>,
    current: impl FnOnce() -> T,
) -> Option<T> {
    use crate::edit_history::UndoStep;
    match undo_redo_request(ui, history.can_undo(), history.can_redo())? {
        UndoStep::Undo => history.undo(current()),
        UndoStep::Redo => history.redo(current()),
    }
}

/// The ↩/↪ buttons plus Ctrl+Z / Ctrl+Y (and Ctrl+Shift+Z) from this window's own input;
/// the step asked for, if it can be taken. The keys are left alone while a widget has the
/// keyboard, so Ctrl+Z in a text field undoes the typing, not an edit of the window's.
pub(crate) fn undo_redo_request(
    ui: &mut egui::Ui,
    can_undo: bool,
    can_redo: bool,
) -> Option<crate::edit_history::UndoStep> {
    let keys = !ui.ctx().egui_wants_keyboard_input();
    undo_redo_buttons(ui, can_undo, can_redo, keys, false)
}

/// The width of [`undo_redo_request`]'s pair, for a row that keeps room for it.
pub(crate) fn undo_redo_width() -> f32 {
    2.0 * UNDO_REDO_MIN_SIZE.x + UNDO_REDO_GAP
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
            glyph_pill(ui, glyph, enabled)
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
                .on_hover_text(texts::text("widgets.undo"))
                .clicked();
            let redo = add(ui, can_redo, icons::REDO)
                .on_hover_text(texts::text("widgets.redo"))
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

/// One small DAW pill showing `glyph`, the face of the Top menu's undo/redo pair.
pub(crate) fn glyph_pill(ui: &mut egui::Ui, glyph: &str, enabled: bool) -> egui::Response {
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
}

/// A Back and a Forward arrow side by side, spaced like the undo/redo pair (the Online
/// libraries' bar). The caller adds the hover texts: beside a docked web page they need
/// the wrapper's overlay.
pub(crate) fn back_forward_pair(
    ui: &mut egui::Ui,
    can_back: bool,
    can_forward: bool,
) -> (egui::Response, egui::Response) {
    ui.scope(|ui| {
        ui.spacing_mut().button_padding = UNDO_REDO_PADDING;
        ui.spacing_mut().item_spacing.x = UNDO_REDO_GAP;
        (
            glyph_pill(ui, icons::BACK, can_back),
            glyph_pill(ui, icons::FORWARD, can_forward),
        )
    })
    .inner
}

/// The Undo and Redo chords of the shortcut table, from this window's own input, when `keys`.
pub(crate) fn undo_redo_keys(ui: &egui::Ui, keys: bool) -> (bool, bool) {
    use crate::actions::{pressed, Action};
    let ctx = ui.ctx();
    (
        keys && pressed(ctx, Action::Undo),
        keys && pressed(ctx, Action::Redo),
    )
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

/// The pill's corner radius, every style's: a text field's and a dropdown's too
/// (`flat_field`), so every hovered face shows the same corner dots.
pub(crate) const PILL_ROUNDING: f32 = 3.0;

/// How far a hovered, unlit pill leans toward its accent.
const PILL_HOVER_TINT: f32 = 0.22;

/// How lit a pill is: a two-state pill is `Off` or `Selected`; a pill
/// cycling three states (the Triadic Synth's comb buttons: off, once,
/// twice) is `Bright` in its third.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PillLit {
    Off,
    Selected,
    /// Almost white, with a dark label: beyond selected.
    Bright,
}

/// How far a `Bright` pill's fill is from the accent toward white.
const BRIGHT_PILL_WHITENESS: f32 = 0.85;

/// How far a `Bright` DAW pill's accent is toward white (a panel pill's is
/// `BRIGHT_PILL_WHITENESS`).
const DAW_BRIGHT_PILL_WHITENESS: f32 = 0.55;

/// What a [`PillStyle`] decides a face from.
#[derive(Clone, Copy)]
pub(crate) struct PillFaceInput {
    pub lit: PillLit,
    pub hovered: bool,
    pub enabled: bool,
    pub accent: egui::Color32,
}

/// The two looks of the one pill core ([`pill_core`]): the corner radius and the face
/// colours `(fill, label)`. The corner square behind a hovered face, the gradient and the
/// sizing are the core's and identical for both.
#[derive(Clone, Copy)]
pub(crate) struct PillStyle {
    pub rounding: f32,
    pub face: fn(&egui::Visuals, PillFaceInput) -> (egui::Color32, egui::Color32),
}

impl PillStyle {
    /// The DAW chrome: the theme's inactive fill, hover leaning toward the accent.
    pub(crate) const DAW: PillStyle = PillStyle {
        rounding: PILL_ROUNDING,
        face: daw_face,
    };
    /// Plugin panels: the darker `extreme_bg_color` base, the muted accent on hover,
    /// `Bright` as a third state, greyed inside an inactive widget scope.
    pub(crate) const PANEL: PillStyle = PillStyle {
        rounding: PILL_ROUNDING,
        face: panel_face,
    };
    /// A Tracks row's name: the DAW pill's shape and hover, but bare while off (the row's
    /// tint shows through) and lit in the track's own colour with the clip-text label.
    pub(crate) const TRACK: PillStyle = PillStyle {
        rounding: PILL_ROUNDING,
        face: track_face,
    };
}

fn daw_face(visuals: &egui::Visuals, i: PillFaceInput) -> (egui::Color32, egui::Color32) {
    let base = visuals.widgets.inactive.bg_fill;
    if i.lit == PillLit::Bright {
        let fill = super::look::lighten(i.accent, DAW_BRIGHT_PILL_WHITENESS);
        let fill = if i.hovered {
            super::look::lighten(fill, 0.08)
        } else {
            fill
        };
        (fill, egui::Color32::from_gray(24))
    } else if i.lit != PillLit::Off {
        let fill = if i.hovered {
            super::look::lighten(i.accent, 0.08)
        } else {
            i.accent
        };
        (fill, egui::Color32::WHITE)
    } else if i.hovered {
        (
            base.lerp_to_gamma(i.accent, PILL_HOVER_TINT),
            visuals.strong_text_color(),
        )
    } else if i.enabled {
        (base, visuals.text_color())
    } else {
        (base, visuals.weak_text_color())
    }
}

fn track_face(visuals: &egui::Visuals, i: PillFaceInput) -> (egui::Color32, egui::Color32) {
    let label = crate::theme::palette().clip_text;
    match i.lit {
        PillLit::Off if i.hovered => daw_face(visuals, i),
        PillLit::Off => (egui::Color32::TRANSPARENT, visuals.text_color()),
        _ if i.hovered => (super::look::lighten(i.accent, 0.08), label),
        _ => (i.accent, label),
    }
}

fn panel_face(visuals: &egui::Visuals, i: PillFaceInput) -> (egui::Color32, egui::Color32) {
    if super::WidgetState::current() == super::WidgetState::Inactive {
        // Close to the pane, so an inert pill doesn't stand out.
        let inactive = super::inactive_look(visuals);
        return match i.lit {
            PillLit::Off => (inactive.pill, visuals.text_color()),
            PillLit::Selected | PillLit::Bright => (inactive.edge, inactive.selected_pill_text),
        };
    }
    match i.lit {
        PillLit::Bright => (
            i.accent
                .lerp_to_gamma(egui::Color32::WHITE, BRIGHT_PILL_WHITENESS),
            egui::Color32::from_gray(24),
        ),
        PillLit::Selected => (i.accent, egui::Color32::WHITE),
        PillLit::Off if i.hovered => (crate::theme::muted_accent(i.accent), visuals.text_color()),
        PillLit::Off => (visuals.extreme_bg_color, visuals.text_color()),
    }
}

/// The one button primitive of the DAW chrome: a button or a toggle, text or a painted
/// glyph, `size` exactly, in [`PillStyle::DAW`]. Off: the theme's inactive fill. Hovered: a
/// faint wash of `accent`, the label in the strong text colour, and a square of the hovered
/// outline colour drawn exactly behind the rounded face, so only its four corners show. On:
/// `accent`, white label. Every face has the subtle gradient (`look::fill_rect`). Disabled:
/// no hover, the label weak, no clicks.
pub(crate) fn pill_painted(
    ui: &mut egui::Ui,
    size: egui::Vec2,
    on: bool,
    accent: egui::Color32,
    enabled: bool,
    paint: impl FnOnce(&egui::Painter, egui::Rect, egui::Color32),
) -> egui::Response {
    let lit = if on { PillLit::Selected } else { PillLit::Off };
    pill_painted_lit(ui, size, lit, accent, enabled, paint)
}

/// [`pill_painted`] with the whole [`PillLit`] range, for a pill cycling three states.
pub(crate) fn pill_painted_lit(
    ui: &mut egui::Ui,
    size: egui::Vec2,
    lit: PillLit,
    accent: egui::Color32,
    enabled: bool,
    paint: impl FnOnce(&egui::Painter, egui::Rect, egui::Color32),
) -> egui::Response {
    pill_core(ui, size, PillStyle::DAW, lit, accent, enabled, paint)
}

/// The single painter of every pill face, DAW and plugin panel alike: allocates `size`,
/// picks the face from `style`, draws the exact-size corner square behind it when hovered,
/// then the gradient face, then `paint(painter, rect, label colour)`.
pub(crate) fn pill_core(
    ui: &mut egui::Ui,
    size: egui::Vec2,
    style: PillStyle,
    lit: PillLit,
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
    let hovered = enabled
        && response.hovered()
        && super::WidgetState::current() == super::WidgetState::Active;
    let (fill, color) = (style.face)(
        visuals,
        PillFaceInput {
            lit,
            hovered,
            enabled,
            accent,
        },
    );
    if ui.is_rect_visible(rect) {
        // The square and the face unclipped, as `flat_field` draws them, so a pill's corner
        // dots are exactly a text field's; only the label is held inside the face.
        let painter = ui.painter();
        if hovered {
            // Exactly the face's rect, unrounded: only the corners show around it.
            painter.rect_filled(rect, 0.0, visuals.widgets.hovered.bg_stroke.color);
        }
        if fill.a() > 0 {
            super::look::fill_rect(painter, rect, style.rounding, fill);
        }
        paint(&painter.with_clip_rect(rect), rect, color);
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
                v.corner_radius = egui::CornerRadius::same(PILL_ROUNDING as u8);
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

/// The font of every pill label and of the "+" glyphs beside them (the lane's "+" button, the
/// effect pane's add box: the body style is this size too).
pub(crate) fn pill_font() -> egui::FontId {
    egui::FontId::proportional(crate::UI_FONT_SIZE)
}

/// The width a text pill needs for `text`: its measured label plus the button padding.
pub(crate) fn pill_width(ui: &egui::Ui, text: &str) -> f32 {
    let font = pill_font();
    ui.painter()
        .layout_no_wrap(text.to_owned(), font, egui::Color32::WHITE)
        .size()
        .x
        + 2.0 * ui.spacing().button_padding.x
}

/// A text pill `width` wide (its label's own width when `None`), cut with an ellipsis if
/// it doesn't fit: [`pill_sized`] at the interact height.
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
    pill_sized(ui, text, size, on, accent, enabled)
}

/// A text pill of exactly `size`, its label centred and cut with an ellipsis if it doesn't
/// fit: [`pill_painted`] with a label.
pub(crate) fn pill_sized(
    ui: &mut egui::Ui,
    text: &str,
    size: egui::Vec2,
    on: bool,
    accent: egui::Color32,
    enabled: bool,
) -> egui::Response {
    let lit = if on { PillLit::Selected } else { PillLit::Off };
    pill_sized_lit(ui, text, size, lit, accent, enabled, None)
}

/// [`pill_sized`] whose face fills from the left while something loads: the share of the
/// width and its colour, under the label.
pub(crate) fn pill_filling(
    ui: &mut egui::Ui,
    text: &str,
    size: egui::Vec2,
    on: bool,
    accent: egui::Color32,
    fill: Option<(f32, egui::Color32)>,
) -> egui::Response {
    let lit = if on { PillLit::Selected } else { PillLit::Off };
    pill_sized_lit(ui, text, size, lit, accent, true, fill)
}

/// [`pill_sized`] with the whole [`PillLit`] range.
fn pill_sized_lit(
    ui: &mut egui::Ui,
    text: &str,
    size: egui::Vec2,
    lit: PillLit,
    accent: egui::Color32,
    enabled: bool,
    fill: Option<(f32, egui::Color32)>,
) -> egui::Response {
    let pad = ui.spacing().button_padding.x;
    pill_painted_lit(ui, size, lit, accent, enabled, |painter, rect, color| {
        if let Some((share, shade)) = fill {
            let mut filled = rect;
            filled.set_width(rect.width() * share.clamp(0.0, 1.0));
            painter.rect_filled(filled, PILL_ROUNDING, shade);
        }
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

/// [`pill_button`] that can be disabled (greyed, no hover wash, no clicks). A disabled one
/// reports `enabled() == false`, so `on_disabled_hover_text` shows (the face is greyed by
/// `pill_core` already; the flag changes no pixel).
pub(crate) fn pill_button_enabled(ui: &mut egui::Ui, text: &str, enabled: bool) -> egui::Response {
    let accent = crate::theme::palette().daw_accent;
    let mut response = pill(ui, text, None, false, accent, enabled);
    if !enabled {
        response.flags.remove(egui::response::Flags::ENABLED);
    }
    response
}

/// A text toggle in the DAW chrome (Snap, Show all): a [`pill`] lit with the DAW accent.
pub(crate) fn pill_toggle(ui: &mut egui::Ui, text: &str, on: bool) -> egui::Response {
    pill_cycle(ui, text, if on { PillLit::Selected } else { PillLit::Off })
}

/// A text toggle with a third state (Ghost notes: off, on, expanded): [`pill_toggle`] when
/// `lit` is `Off` or `Selected`, and in `Bright` the DAW accent washed toward white with a
/// dark label. The click is the caller's to turn into the next state.
pub(crate) fn pill_cycle(ui: &mut egui::Ui, text: &str, lit: PillLit) -> egui::Response {
    let size = egui::vec2(pill_width(ui, text), ui.spacing().interact_size.y);
    pill_sized_lit(
        ui,
        text,
        size,
        lit,
        crate::theme::palette().daw_accent,
        true,
        None,
    )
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
        let stroke = icons::line_art_stroke(side, color);
        icons::paint_power(ui.painter(), rect.shrink(side * 0.15), stroke);
    }
    response
}

/// The small "+" square of the effect pane's Add box: black, grey outline, the glyph strong on
/// hover. The Tracks lane's new-clip button and the ruler's new-section button draw it.
pub(crate) fn plus_square(
    painter: &egui::Painter,
    visuals: &egui::Visuals,
    rect: egui::Rect,
    hovered: bool,
) {
    let (stroke, label_color) = if hovered {
        (
            visuals.widgets.hovered.bg_stroke,
            visuals.strong_text_color(),
        )
    } else {
        (
            visuals.widgets.noninteractive.bg_stroke,
            visuals.weak_text_color(),
        )
    };
    painter.rect(
        rect,
        visuals.widgets.noninteractive.corner_radius,
        visuals.extreme_bg_color,
        stroke,
        egui::StrokeKind::Inside,
    );
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        "+",
        pill_font(),
        label_color,
    );
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_buttons_are_wide_enough_for_their_glyph() {
        let ctx = crate::fonts::context();
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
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
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                // The app's breathing room widens every button's padding.
                ui.spacing_mut().button_padding.x = 16.0;
                ui.spacing_mut().item_spacing.x = 8.0;
                let rect = ui
                    .horizontal(|ui| {
                        super::undo_redo_request(ui, true, true);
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

    /// One frame drawing a panel pill then a DAW pill side by side; the pointer, when
    /// given, at `hover`. Returns the output and the two pill rects.
    fn two_pills(
        ctx: &egui::Context,
        hover: Option<egui::Pos2>,
        rects: &std::cell::Cell<[egui::Rect; 2]>,
    ) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(400.0, 100.0),
            )),
            events: hover.map(egui::Event::PointerMoved).into_iter().collect(),
            ..Default::default()
        };
        crate::headless_frame::run_frame(ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                ui.horizontal(|ui| {
                    let panel = crate::ui::widgets::button_pill(ui, "Init", false, 60.0);
                    let daw = super::pill(ui, "Mute", Some(60.0), false, egui::Color32::RED, true);
                    rects.set([panel.rect, daw.rect]);
                    let fills: Vec<Option<egui::Color32>> = [panel.id, daw.id]
                        .iter()
                        .map(|id| ui.ctx().data(|d| d.get_temp(id.with("toggle_fill"))))
                        .collect();
                    ui.ctx()
                        .data_mut(|d| d.insert_temp(egui::Id::new("fills"), fills));
                });
            });
        })
    }

    fn recorded_fills(ctx: &egui::Context) -> Vec<Option<egui::Color32>> {
        ctx.data(|d| d.get_temp(egui::Id::new("fills"))).unwrap()
    }

    #[test]
    fn a_panel_pill_and_a_daw_pill_share_one_painter() {
        let ctx = crate::fonts::context();
        let rects = std::cell::Cell::new([egui::Rect::NOTHING; 2]);
        let _ = two_pills(&ctx, None, &rects);
        let _ = two_pills(&ctx, None, &rects);
        // The core alone records a fill under this key: both pills went through it.
        let fills = recorded_fills(&ctx);
        let visuals = ctx.global_style().visuals.clone();
        assert_eq!(fills[0], Some(visuals.extreme_bg_color));
        assert_eq!(fills[1], Some(visuals.widgets.inactive.bg_fill));
    }

    #[test]
    fn the_panel_style_keeps_its_base_and_hover_and_the_one_rounding() {
        let visuals = egui::Visuals::dark();
        let accent = egui::Color32::from_rgb(200, 80, 40);
        let input = |lit, hovered| super::PillFaceInput {
            lit,
            hovered,
            enabled: true,
            accent,
        };
        let panel = super::PillStyle::PANEL;
        // One corner radius for every style, so every hover shows the same corner dots.
        for style in [panel, super::PillStyle::DAW, super::PillStyle::TRACK] {
            assert_eq!(style.rounding, super::PILL_ROUNDING);
        }
        let (off, _) = (panel.face)(&visuals, input(super::PillLit::Off, false));
        assert_eq!(off, visuals.extreme_bg_color);
        let (hover, _) = (panel.face)(&visuals, input(super::PillLit::Off, true));
        assert_eq!(hover, crate::theme::muted_accent(accent));
        let (selected, label) = (panel.face)(&visuals, input(super::PillLit::Selected, true));
        assert_eq!((selected, label), (accent, egui::Color32::WHITE));
        let (bright, label) = (panel.face)(&visuals, input(super::PillLit::Bright, false));
        assert_eq!(label, egui::Color32::from_gray(24));
        assert_ne!(bright, accent);
    }

    #[test]
    fn a_bright_daw_pill_is_lighter_than_a_selected_one_and_the_toggle_is_unchanged() {
        let ctx = crate::fonts::context();
        let fills = std::cell::Cell::new([None; 3]);
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let on = super::pill_toggle(ui, "A", true);
                let bright = super::pill_cycle(ui, "B", super::PillLit::Bright);
                let plain = super::pill(
                    ui,
                    "A",
                    None,
                    true,
                    crate::theme::palette().daw_accent,
                    true,
                );
                let get =
                    |r: &egui::Response| ui.ctx().data(|d| d.get_temp(r.id.with("toggle_fill")));
                fills.set([get(&on), get(&bright), get(&plain)]);
            });
        });
        let [on, bright, plain] = fills.get().map(|f: Option<egui::Color32>| f.unwrap());
        assert_eq!(on, plain, "the two-state toggle looks as before");
        let sum = |c: egui::Color32| c.r() as u32 + c.g() as u32 + c.b() as u32;
        assert!(sum(bright) > sum(on), "{bright:?} vs {on:?}");
    }

    #[test]
    fn a_hovered_panel_pill_paints_its_corner_square_exactly_behind_its_face() {
        let ctx = crate::fonts::context();
        let rects = std::cell::Cell::new([egui::Rect::NOTHING; 2]);
        let _ = two_pills(&ctx, None, &rects);
        let panel_rect = rects.get()[0];
        let _ = two_pills(&ctx, Some(panel_rect.center()), &rects);
        let out = two_pills(&ctx, Some(panel_rect.center()), &rects);
        let hover = ctx.global_style().visuals.widgets.hovered.bg_stroke.color;
        let squares: Vec<egui::Rect> = out
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(r)
                    if r.fill == hover && r.corner_radius == egui::CornerRadius::ZERO =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            squares,
            vec![panel_rect],
            "one square, exactly the face's rect"
        );
    }

    #[test]
    fn mute_solo_and_arm_go_through_the_pill_core() {
        // Mute/Solo (and the transport, the arm toggles) are daw_toggle_button, which is
        // pill_painted, which is the core; the core records a fill.
        let ctx = crate::fonts::context();
        let mut fill = None;
        let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let r = super::daw_toggle_button(
                    ui,
                    egui::vec2(20.0, 16.0),
                    true,
                    "M",
                    None,
                    egui::Color32::RED,
                );
                fill = ui.ctx().data(|d| d.get_temp(r.id.with("toggle_fill")));
            });
        });
        assert_eq!(fill, Some(egui::Color32::RED));
    }
}

#[cfg(test)]
mod corner_tests {
    use eframe::egui;

    /// Every filled rounded rect drawn in one frame, and whether any outline was drawn.
    fn faces(draw: impl Fn(&mut egui::Ui)) -> (Vec<egui::epaint::RectShape>, bool) {
        fn walk(shape: &egui::Shape, rects: &mut Vec<egui::epaint::RectShape>, lines: &mut bool) {
            match shape {
                egui::Shape::Rect(r) if r.corner_radius != egui::CornerRadius::ZERO => {
                    rects.push(r.clone());
                    *lines |= r.stroke.width > 0.0;
                }
                egui::Shape::Path(p) => *lines |= p.stroke.width > 0.0,
                egui::Shape::LineSegment { .. } => *lines = true,
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, rects, lines)),
                _ => {}
            }
        }
        let ctx = crate::fonts::context();
        // Flat: the face is the rect itself; rich, it is `look::fill_rect`'s feathered mesh
        // with the same corners (`look.rs`'s tests pin that).
        super::super::look::Look::set(&ctx, super::super::look::Look::Flat);
        let out = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| draw(ui));
        });
        let (mut rects, mut lines) = (Vec::new(), false);
        for s in &out.shapes {
            walk(&s.shape, &mut rects, &mut lines);
        }
        (rects, lines)
    }

    /// The tempo box's corner (a `flat_field` around a `DragField`) is the reference: a pill
    /// of either style, the track name pill and a dropdown draw the same rounded rect, with
    /// no outline that would eat into the hover's corner dots.
    #[test]
    fn every_face_has_the_tempo_boxs_corner_and_no_outline() {
        let (tempo, tempo_lines) = faces(|ui| {
            let mut bpm = 120.0_f64;
            super::flat_field(ui, |ui| ui.add(super::DragField::new(&mut bpm)));
        });
        assert_eq!(tempo.len(), 1, "{tempo:?}");
        assert!(!tempo_lines);
        let reference = tempo[0].corner_radius;
        assert_eq!(
            reference,
            egui::CornerRadius::same(super::PILL_ROUNDING as u8)
        );
        let accent = egui::Color32::from_rgb(200, 80, 40);
        let size = egui::vec2(80.0, 28.0);
        for style in [
            super::PillStyle::DAW,
            super::PillStyle::PANEL,
            super::PillStyle::TRACK,
        ] {
            let (rects, lines) = faces(|ui| {
                super::pill_core(
                    ui,
                    size,
                    style,
                    super::PillLit::Selected,
                    accent,
                    true,
                    |_, _, _| {},
                );
            });
            assert_eq!(rects.len(), 1, "{rects:?}");
            assert_eq!(rects[0].corner_radius, reference);
            assert_eq!(rects[0].rect.size(), size);
            assert!(!lines, "a pill face drew an outline");
        }
    }
}
