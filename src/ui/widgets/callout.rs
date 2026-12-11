//! The callout: the one place a plugin panel keeps a message. A small mark in the panel's bar;
//! hovering it shows the full text, a click opens it under the mark until the user clicks
//! outside or presses Escape. A Warning is a message to read once (the caller drops it when
//! the popup closes); an Info is permanent. The popup never outgrows its window: long text
//! scrolls, and a popup that needs to scroll has a close X at its top right.

use super::*;
use crate::ui::icons;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CalloutKind {
    /// A plugin's own warning or failure: the theme's warning colour.
    Warning,
    /// Neutral information (the Slim Piano's credits): the weak text colour.
    Info,
}

impl CalloutKind {
    /// The Warning's text glyph; the Info mark is drawn ([`icons::PaintedIcon::Info`]).
    fn glyph(self) -> Option<&'static str> {
        match self {
            Self::Warning => Some(icons::WARNING),
            Self::Info => None,
        }
    }

    fn color(self, ui: &egui::Ui, hovered: bool) -> egui::Color32 {
        match self {
            Self::Warning => theme::palette().status_warn,
            Self::Info if hovered => ui.visuals().text_color(),
            Self::Info => ui.visuals().weak_text_color(),
        }
    }
}

/// The gap between the mark and its popup.
const POPUP_GAP: f32 = 4.0;

/// The mark's own size: a pill's height, so it sits level with the bar's pills.
pub(crate) fn callout_size(ui: &egui::Ui, kind: CalloutKind) -> egui::Vec2 {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let glyph_width = kind
        .glyph()
        .map_or(0.0, |g| text_width_in_font(ui, g, &font) + 4.0);
    egui::vec2(glyph_width.max(PILL_HEIGHT), PILL_HEIGHT)
}

/// The most a popup's text can take of its window: the window's content rect less the frame
/// and a gap on each side, at most [`crate::fonts::TOOLTIP_WIDTH`] wide.
fn room(ui: &egui::Ui) -> egui::Vec2 {
    let margin = egui::Frame::popup(ui.style()).total_margin().sum();
    let window = ui.ctx().content_rect().size();
    egui::vec2(
        crate::fonts::TOOLTIP_WIDTH.min(window.x - margin.x),
        window.y - margin.y - 2.0 * POPUP_GAP,
    )
}

/// The close X of a popup too big to fit its window.
fn close_x(ui: &mut egui::Ui) -> egui::Response {
    let size = egui::vec2(PILL_HEIGHT, PILL_HEIGHT);
    let accent = theme::palette().daw_accent;
    pill_painted(ui, size, false, accent, true, |painter, rect, color| {
        let arm = rect.shrink(rect.height() * 0.3);
        // line, not a border: the strokes of the X
        let stroke = egui::Stroke::new(1.5_f32, color);
        painter.line_segment([arm.left_top(), arm.right_bottom()], stroke);
        painter.line_segment([arm.left_bottom(), arm.right_top()], stroke);
    })
}

/// The mark showing `text`, `salt` telling this callout from another in the same `ui`. True
/// the frame its popup closes (a click outside, Escape or a click on the mark).
pub(crate) fn callout(
    ui: &mut egui::Ui,
    salt: impl std::hash::Hash,
    kind: CalloutKind,
    text: &str,
) -> bool {
    let id = ui.id().with(("callout", salt));
    let open_id = id.with("open");
    let mut open = ui
        .memory(|m| m.data.get_temp::<bool>(open_id))
        .unwrap_or(false);
    let (rect, response) = ui.allocate_exact_size(callout_size(ui, kind), egui::Sense::click());
    let color = kind.color(ui, response.hovered() || open);
    let font = egui::TextStyle::Body.resolve(ui.style());
    // not a pill: a bare mark with no face, beside the bar's pills
    match kind.glyph() {
        Some(glyph) => {
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                glyph,
                font,
                color,
            );
        }
        None => icons::paint_icon(
            ui.painter(),
            rect.shrink(3.0),
            icons::PaintedIcon::Info,
            color,
        ),
    }
    let room = room(ui);
    let text_height = |ui: &egui::Ui| {
        let font = egui::TextStyle::Body.resolve(ui.style());
        let galley = ui.painter().layout(text.to_owned(), font, color, room.x);
        galley.size().y
    };
    let big = text_height(ui) > room.y;
    if !open {
        response.clone().on_hover_ui(|ui| {
            ui.set_max_width(room.x);
            if big {
                // A tooltip cannot scroll: show the rows that fit, cut with an ellipsis.
                let font = egui::TextStyle::Body.resolve(ui.style());
                let rows = (room.y / ui.fonts_mut(|f| f.row_height(&font))).floor() as usize;
                let mut job = egui::text::LayoutJob::simple(
                    text.to_owned(),
                    font,
                    ui.visuals().text_color(),
                    room.x,
                );
                job.wrap.max_rows = rows.saturating_sub(1).max(1);
                ui.label(job);
            } else {
                ui.label(text);
            }
        });
    }
    let mut closed = false;
    if response.clicked() {
        open = !open;
        closed = !open;
    }
    if open {
        let mut x_clicked = false;
        let popup = egui::Area::new(id.with("popup"))
            .order(DIALOG_ORDER)
            .fixed_pos(rect.left_bottom() + egui::vec2(0.0, POPUP_GAP))
            .constrain(true)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_max_width(room.x);
                    let mut height = room.y;
                    if big {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                            x_clicked = close_x(ui).clicked();
                        });
                        height -= PILL_HEIGHT + ui.spacing().item_spacing.y;
                    }
                    egui::ScrollArea::vertical()
                        .max_height(height)
                        .show(ui, |ui| ui.label(text));
                });
            });
        if x_clicked {
            open = false;
            closed = true;
        }
        // The mark is inside the dismiss rect: its own click is the toggle above.
        if menu_dismissed(ui.ctx(), popup.response.rect.union(rect)) {
            open = false;
            closed = true;
        }
        // Escape closes this popup only, not the window it sits in.
        if closed && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        }
    }
    ui.memory_mut(|m| m.data.insert_temp(open_id, open));
    closed
}
