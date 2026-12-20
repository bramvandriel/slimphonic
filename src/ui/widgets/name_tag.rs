//! The name tag: a small flat label naming who is editing a piece (`SaveState::holder_tag`), in
//! the person's colour, grey when they are not seen any more. Two painters share the drawing:
//! `paint_name_tag` for lanes and clips (no `Ui`, no hover) and `name_tag` for rows.

use super::*;
use crate::collab::locks::Tag;
use eframe::egui::{Align2, Color32, Galley, Painter, Rect};

const TAG_HEIGHT: f32 = 12.0;
const TAG_PAD: f32 = 3.0;
/// The widest the name gets, in points; a longer one ends in "…".
const NAME_MAX_WIDTH: f32 = 70.0;
pub(super) const GONE_GREY: u8 = 110;

/// The tag's text (and `mark` behind the name), laid out in the colour its background wants
/// (black on a person's hue, white on the grey), and the background; the name is cut to
/// `max_width`.
fn layout(painter: &Painter, tag: &Tag, mark: &str, max_width: f32) -> (Arc<Galley>, Color32) {
    let (bg, fg) = match tag.hue {
        Some(hue) => (name_color::person_color(hue), Color32::BLACK),
        None => (Color32::from_gray(GONE_GREY), Color32::WHITE),
    };
    let font = crate::fonts::small_font();
    let width = |text: &str| {
        let galley = painter.layout_no_wrap(text.to_string(), font.clone(), fg);
        galley.size().x
    };
    let mut name = tag.name.to_string();
    if width(&name) > max_width {
        while !name.is_empty() && width(&format!("{name}…")) > max_width {
            name.pop();
        }
        name.push('…');
    }
    (
        painter.layout_no_wrap(format!("{name}{mark}"), font, fg),
        bg,
    )
}

fn size_of(galley: &Galley) -> egui::Vec2 {
    egui::vec2(galley.size().x + 2.0 * TAG_PAD, TAG_HEIGHT)
}

fn paint_at(painter: &Painter, rect: Rect, galley: Arc<Galley>, bg: Color32) {
    painter.rect_filled(rect, 2.0, bg);
    let at = rect.center() - galley.size() / 2.0;
    painter.galley(at, galley, Color32::PLACEHOLDER);
}

/// Paints the tag with `align` of its box at `corner`, `mark` (" S", " L") behind the name;
/// returns its rect.
pub(crate) fn paint_name_tag(
    painter: &Painter,
    corner: egui::Pos2,
    align: Align2,
    tag: &Tag,
    mark: &str,
) -> Rect {
    let (galley, bg) = layout(painter, tag, mark, NAME_MAX_WIDTH);
    let rect = align.anchor_size(corner, size_of(&galley));
    paint_at(painter, rect, galley, bg);
    rect
}

/// `add` (a list row's name) in what is left of the row's width after the `tag` at its right
/// end, so a long name is cut before the tag; with no tag, `add` alone.
pub(crate) fn with_name_tag<R>(
    ui: &mut egui::Ui,
    tag: Option<Tag>,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let Some(tag) = tag else {
        return add(ui);
    };
    let right_to_left = egui::Layout::right_to_left(egui::Align::Center);
    ui.with_layout(right_to_left, |ui| {
        name_tag(ui, &tag);
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), add)
            .inner
    })
    .inner
}

/// The tag in a row's flow, with its hover text; its name is cut to the room the row has left.
// not a pill: a label, it takes no click and has no hover face.
pub(crate) fn name_tag(ui: &mut egui::Ui, tag: &Tag) {
    let room = (ui.available_width() - 2.0 * TAG_PAD).clamp(0.0, NAME_MAX_WIDTH);
    let (galley, bg) = layout(ui.painter(), tag, "", room);
    let (rect, response) = ui.allocate_exact_size(size_of(&galley), egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        paint_at(ui.painter(), rect, galley, bg);
    }
    let name = &tag.name;
    let hover = match (tag.mine, tag.hue) {
        (true, _) => crate::texts::text("tags.mine").to_string(),
        (false, Some(_)) => crate::texts::fill("tags.editing", &[("name", name)]),
        (false, None) => crate::texts::fill("tags.gone", &[("name", name)]),
    };
    response.on_hover_text(hover);
}
