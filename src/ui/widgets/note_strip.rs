//! The strip under a sample's waveform that names its notes and chords: a frame that looks like
//! a clip lying behind the clip. Drawn only, nothing in it answers the pointer.

use super::*;
use crate::sample_analysis::NamedArea;

pub(crate) const NOTE_STRIP_HEIGHT: f32 = 13.0;
/// Between a separator and the name after it.
const NAME_GAP: f32 = 3.0;
/// A narrower area is left out, or its separators would draw as a fence; a narrower gap between
/// two areas gets one separator (an area stops a little before the next onset).
pub(crate) const NARROWEST: f32 = 4.0;

/// What a strip shows; without names it is empty and has no frame.
#[derive(Clone, Default)]
pub(crate) struct NoteStrip {
    pub(crate) names: Vec<NamedArea>,
    /// The frame's and the separators' colour.
    pub(crate) tone: egui::Color32,
    /// The frame's inside; transparent leaves what is behind it.
    pub(crate) fill: egui::Color32,
}

/// Draws `strip` in `rect`, which starts at the clip's bottom edge; `x_of` places an area's
/// seconds.
pub(crate) fn paint_note_strip(
    painter: &egui::Painter,
    rect: egui::Rect,
    strip: &NoteStrip,
    x_of: impl Fn(f64) -> f32,
) {
    if strip.names.is_empty() {
        return;
    }
    let painter = painter.with_clip_rect(rect.intersect(painter.clip_rect()));
    let line = egui::Stroke::new(theme::BORDER_WIDTH, strip.tone);
    // From behind the clip, so only the lower corners show.
    let behind = rect.with_min_y(rect.top() - 2.0 * theme::CLIP_RADIUS);
    let inside = egui::StrokeKind::Inside;
    painter.rect(behind, theme::CLIP_RADIUS, strip.fill, line, inside);

    // A name starts and fits in the part in view.
    let rect = egui::Rect::from_x_y_ranges(painter.clip_rect().x_range(), rect.y_range());
    let mut spans: Vec<_> = (strip.names.iter())
        .map(|area| (x_of(area.from), x_of(area.to), area.name.as_str()))
        .filter(|(from, to, _)| to - from >= NARROWEST && *to > rect.left() && *from < rect.right())
        .collect();
    // A mirrored sample's areas come last to first.
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (i, &(from, to, name)) in spans.iter().enumerate() {
        let next = spans.get(i + 1).map_or(f32::INFINITY, |next| next.0);
        let joined = next - to < NARROWEST;
        for x in [Some(from), (!joined).then_some(to)].into_iter().flatten() {
            if rect.x_range().contains(x) {
                painter.vline(x, rect.y_range(), line);
            }
        }
        let start = from.max(rect.left()) + NAME_GAP;
        let room = if joined { next } else { to }.min(rect.right()) - start;
        // A chord that does not fit goes without its bass.
        let short = name.split('/').next().unwrap_or(name);
        // Near-white in every strip: it reads on any track's dark fill and without one.
        let color = theme::palette().clip_text;
        let laid_out =
            |text: &str| painter.layout_no_wrap(text.to_owned(), crate::fonts::small_font(), color);
        let mut texts = [name, short].into_iter().map(laid_out);
        if let Some(text) = texts.find(|t| t.size().x <= room) {
            let left = egui::pos2(start, rect.center().y);
            let at = egui::Align2::LEFT_CENTER.anchor_size(left, text.size());
            painter.galley(at.min, text, color);
        }
    }
}
